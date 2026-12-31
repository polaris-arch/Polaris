//! Read the shared saved routing publication on the host's existing config
//! change turn. There is no separate config store, scheduler, or reader lease.

use std::collections::HashMap;

use polaris_config_engine::user_config::{
    auto_select::{pin_from, AutoSelectPin},
    builtin_geo_rulesets::{builtin_geo_rulesets, builtin_id_for, GeoCategory},
    network_profile::{is_valid_wifi_ssid, NetworkProfile},
    proxy_mode::ProxyModeType,
    rule::{
        CombineMode, Rule, RuleAction, RuleCondition, RuleDnsAnswerMode, RuleDnsResolver, RuleType,
    },
    rule_conditions,
    rule_resource_refs::RuleResourceRef,
    rule_validate::is_android_package_name,
};
use polaris_helper_proto::Platform;
use polaris_slint_desktop_surface::{
    Dashboard, DnsReferences, PageData, PageRow, PageStatus, ReferenceGroup, RoutingPages,
    RoutingResourcePage, RoutingResourceRow, RoutingSection, RoutingText,
};
use serde::Deserialize;
use serde_json::Value;
use slint::{ModelRc, SharedString, VecModel};

use crate::{
    commands::{
        config::{
            check_runtime_staged_routing_edit, config_version, discard_runtime_staged_settings,
            overlay_runtime_staged_settings, project_unlocked_ui_view,
            read_runtime_staged_settings, stage_runtime_network_profiles_edit,
            stage_runtime_routing_edit, stage_runtime_settings_edit,
        },
        rules::{
            apply_prepared_resource_removal, configured_rules_in_order,
            inspect_resources_for_config, referenced_resource_check, refresh_resource_for_runtime,
            rule_toggle_state, toggle_rule_in_candidate, RuleResourceListItem,
        },
    },
    i18n::{runtime_lang, Lang},
    runtime::config::{
        Decision, PreparedConfigEdit, RoutingPlacement, StagedRoutingScope, StagedSettingsDiscard,
        StagedSettingsError, StagedSettingsScope,
    },
    runtime::proxy::{
        runtime_config::{HotConfigEditOutcome, StagedSaveOwner},
        ProxyStatus,
    },
    runtime::subscription_scheduler::{now_ms, rfc3339_to_epoch_ms},
    runtime::AppRuntime,
};

mod application;
mod editor;
mod entity;
mod picker;
mod region;
mod repair_notice;
mod scene_status;
pub(super) use application::{attach as bind_application_catalog, release_catalog_if_loaded};
pub(super) use editor::save_rule_conditions;
pub(crate) use editor::{
    begin_rule_edit, delete_rule, move_rule, preview_rule, reselect_placement, save_rule,
    select_new_rule_scene,
};
pub(super) use entity::wifi::attach as bind_scene_wifi;
pub(crate) use entity::{begin_entity_edit, create_rule_scene, delete_entity, save_entity};
pub(crate) use picker::{handle_picker, refresh_one, save_resource_with_progress, IconThumbnails};
pub(super) use region::applied_feedback as region_applied_feedback;
pub(super) use repair_notice::RepairNotice;
pub(super) use scene_status::SceneStatusView;

const NETWORK_PROFILES: &str = "networkProfiles";

pub(crate) enum WriteReceipt {
    Runtime(Option<HotConfigEditOutcome>),
    Staged,
    Reverted,
}

pub(crate) type WriteResult = Result<WriteReceipt, &'static str>;

fn staged_write_error(error: StagedSettingsError) -> &'static str {
    match error {
        StagedSettingsError::Conflict => "RULE_CONFLICT",
        StagedSettingsError::Blocked => "CONFIG_WRITE_PENDING",
        _ => "CONFIG_WRITE_FAILED",
    }
}

fn scene_stage_revision(owner: &AppRuntime) -> Result<u64, &'static str> {
    let staged = read_runtime_staged_settings(owner).map_err(staged_write_error)?;
    if staged.legacy_pending
        || staged
            .fields
            .iter()
            .any(|field| field.path() == NETWORK_PROFILES)
    {
        return Err("CONFIG_WRITE_PENDING");
    }
    Ok(staged.revision)
}

fn effective_routing(owner: &AppRuntime, saved: &Value) -> Result<Option<Value>, &'static str> {
    effective_routing_snapshot(owner, saved).map(|(value, _)| value)
}

pub(super) fn effective_routing_snapshot(
    owner: &AppRuntime,
    saved: &Value,
) -> Result<(Option<Value>, u64), &'static str> {
    let staged = read_runtime_staged_settings(owner).map_err(staged_write_error)?;
    let has_routing_draft = staged.fields.iter().any(|field| {
        let field = field
            .path()
            .split_once('/')
            .map_or(field.path(), |(collection, _)| collection);
        matches!(
            field,
            NETWORK_PROFILES
                | region::PATH
                | region::MODE_PATH
                | "trafficRules"
                | "dnsRules"
                | "routeRuleOrder"
                | "dnsRuleOrder"
                | "appRules"
                | "customAppPresets"
                | "appRoutingEnabled"
                | "ruleResources"
                | "dnsServers"
                | "dnsServerGroups"
                | "dnsDefaults.unmatchedAction"
                | "dnsDefaults.realQueryFallbackAction"
                | "dnsConfig.enableFakeIp"
        )
    });
    if !has_routing_draft {
        return Ok((None, staged.revision));
    }
    let mut effective = saved.clone();
    let applied =
        overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
    if applied.revision != staged.revision {
        return Err("RULE_CONFLICT");
    }
    Ok((Some(effective), staged.revision))
}

enum EditorStage<'a> {
    Scene(u64),
    Settings(StagedSettingsScope, u64),
    Routing(StagedRoutingScope),
    RoutingFromSnapshot(StagedRoutingScope, u64),
    RoutingDefaultFirst(StagedRoutingScope, u64),
    ResourceRemoval(&'a str),
}

async fn apply_editor_write(
    owner: &AppRuntime,
    edit: &PreparedConfigEdit,
    stage: EditorStage<'_>,
) -> WriteResult {
    let scope = match &stage {
        EditorStage::Routing(scope)
        | EditorStage::RoutingFromSnapshot(scope, _)
        | EditorStage::RoutingDefaultFirst(scope, _) => Some(*scope),
        EditorStage::ResourceRemoval(_) => {
            Some(StagedRoutingScope::ResourceRemoval { force: true })
        }
        _ => None,
    };
    let placement = if matches!(stage, EditorStage::RoutingDefaultFirst(..)) {
        RoutingPlacement::DefaultFirst
    } else {
        RoutingPlacement::Prepared
    };
    let routing_stage = scope
        .map(|scope| check_runtime_staged_routing_edit(owner, edit, scope, placement))
        .transpose()
        .map_err(staged_write_error)?;
    if let EditorStage::RoutingFromSnapshot(_, expected)
    | EditorStage::RoutingDefaultFirst(_, expected) = &stage
    {
        if routing_stage != Some(*expected) {
            return Err("RULE_CONFLICT");
        }
    }
    let apply_owner = StagedSaveOwner::capture(owner.proxy(), edit.revision);
    let outcome = match stage {
        EditorStage::ResourceRemoval(id) => apply_prepared_resource_removal(owner, edit, id).await,
        _ => Box::pin(owner.proxy.apply_hot_config_edit_without_restart(edit)).await,
    }
    .map_err(|_| "CONFIG_WRITE_FAILED")?;
    if let HotConfigEditOutcome::NeedsManual(_) = &outcome {
        if let EditorStage::Settings(scope, revision) = stage {
            stage_runtime_settings_edit(owner, edit, revision, apply_owner, scope)
                .map_err(staged_write_error)?;
            return Ok(WriteReceipt::Staged);
        }
        if let EditorStage::Scene(revision) = stage {
            stage_runtime_network_profiles_edit(owner, edit, revision, apply_owner)
                .map_err(staged_write_error)?;
            return Ok(WriteReceipt::Staged);
        }
        if let (Some(scope), Some(revision)) = (scope, routing_stage) {
            stage_runtime_routing_edit(owner, edit, revision, apply_owner, scope, placement)
                .map_err(staged_write_error)?;
            return Ok(WriteReceipt::Staged);
        }
    }
    Ok(WriteReceipt::Runtime(Some(outcome)))
}

fn rule_scope(section: RoutingSection) -> Option<StagedRoutingScope> {
    match section {
        RoutingSection::Traffic => Some(StagedRoutingScope::TrafficRules),
        RoutingSection::Dns => Some(StagedRoutingScope::DnsRules),
        _ => None,
    }
}

pub(crate) fn publish(
    ui: &Dashboard,
    owner: &AppRuntime,
    status: &ProxyStatus,
    only_takeover_changed: bool,
) {
    let published = owner.config().published_config();
    let platform = Platform::current();
    let lang = runtime_lang(Some(owner));
    let effective_takeover = published
        .as_ref()
        .and_then(|(saved, _)| application::effective_takeover(status, saved, platform));
    ui.set_routing_manual_note(
        if effective_takeover == Some(ProxyModeType::Manual) {
            super::words(lang, "rules", "manualNote")
        } else {
            ""
        }
        .into(),
    );
    let process_limited = application::process_scope_limited(effective_takeover);
    if only_takeover_changed && published.is_some() {
        let catalog = ui.get_application_catalog();
        if catalog.ready
            && catalog.match_note.as_str()
                == application::match_note(platform, process_limited, lang)
        {
            return;
        }
    }
    editor::publish_copy(ui, owner);
    entity::publish_copy(ui, owner);
    picker::publish_copy(ui, owner);
    let Some((saved, revision)) = published else {
        ui.set_application_catalog_groups(ModelRc::default());
        ui.set_application_catalog_search_empty(false);
        ui.set_application_catalog(Default::default());
        ui.set_region_routing(Default::default());
        ui.set_traffic_mode(Default::default());
        ui.set_routing_pages(RoutingPages::default());
        ui.set_routing_dns_defaults(ModelRc::default());
        return;
    };
    let Ok((effective, staged_revision)) = effective_routing_snapshot(owner, &saved) else {
        return;
    };
    let display = effective.as_ref().unwrap_or(&saved);
    #[cfg(desktop)]
    editor::refresh_process_note(ui, process_limited, lang);
    entity::publish_dns_defaults(ui, display, owner);
    let mut pages = project(&saved, effective.as_ref(), &Copy::read(ui, lang), lang);
    pages.saved_revision = revision.to_string().into();
    pages.saved_version = config_version(&saved).into();
    pages.staged_revision = staged_revision.to_string().into();
    let prior = ui.get_routing_pages();
    retain_page_rows(&prior, &mut pages);
    if prior.saved_revision == pages.saved_revision
        && prior.saved_version == pages.saved_version
        && prior.staged_revision == pages.staged_revision
    {
        pages.resources = prior.resources;
    } else {
        pages.resources = configured_resource_page(ui, display, lang);
    }
    application::publish(ui, &saved, display, owner, process_limited);
    region::publish(ui, display, owner);
    region::publish_mode(
        ui,
        display,
        owner,
        &pages.saved_revision,
        &pages.saved_version,
        &pages.staged_revision,
    );
    ui.set_routing_pages(pages);
}

pub(super) fn publish_home_mode(ui: &Dashboard, owner: &AppRuntime) {
    let Some((saved, revision)) = owner.config().published_config() else {
        ui.set_traffic_mode(Default::default());
        return;
    };
    let Ok((effective, stage)) = effective_routing_snapshot(owner, &saved) else {
        ui.set_traffic_mode(Default::default());
        return;
    };
    region::publish_mode(
        ui,
        effective.as_ref().unwrap_or(&saved),
        owner,
        &revision.to_string(),
        &config_version(&saved),
        &stage.to_string(),
    );
}

struct Copy {
    mobile: bool,
    no_rules: SharedString,
    no_networks: SharedString,
    unnamed_network: SharedString,
    toggle: SharedString,
    enabled: SharedString,
    disabled: SharedString,
    ssid_missing: SharedString,
    direct: SharedString,
    proxy: SharedString,
    block: SharedString,
}

impl Copy {
    fn read(ui: &Dashboard, lang: Lang) -> Self {
        let t = |key| ui.invoke_routing_text(key);
        Self {
            mobile: ui.get_viewport().mobile,
            no_rules: super::words(lang, "rules", "empty").into(),
            no_networks: t(RoutingText::NoNetworks),
            unnamed_network: t(RoutingText::UnnamedNetwork),
            toggle: t(RoutingText::Toggle),
            enabled: t(RoutingText::Enabled),
            disabled: t(RoutingText::Disabled),
            ssid_missing: t(RoutingText::SsidMissing),
            direct: t(RoutingText::Direct),
            proxy: t(RoutingText::Proxy),
            block: t(RoutingText::Block),
        }
    }

    fn state(&self, enabled: bool) -> SharedString {
        if enabled {
            self.enabled.clone()
        } else {
            self.disabled.clone()
        }
    }

    fn action(&self, action: RuleAction) -> SharedString {
        match action {
            RuleAction::Proxy => self.proxy.clone(),
            RuleAction::Direct => self.direct.clone(),
            RuleAction::Block => self.block.clone(),
        }
    }
}

fn retain_identified_rows<T: Clone + PartialEq + 'static>(
    current: &ModelRc<T>,
    next: &mut ModelRc<T>,
    id: impl Fn(&T) -> &SharedString,
) {
    super::retain_rows_by(current, next, |old, new| id(old) == id(new));
}

fn retain_page_rows(current: &RoutingPages, next: &mut RoutingPages) {
    for (old, new) in [
        (&current.traffic, &mut next.traffic),
        (&current.dns, &mut next.dns),
        (&current.dns_servers, &mut next.dns_servers),
        (&current.dns_groups, &mut next.dns_groups),
        (&current.networks, &mut next.networks),
    ] {
        if old.status == PageStatus::Ready && new.status == PageStatus::Ready {
            retain_identified_rows(&old.rows, &mut new.rows, |row| &row.id);
        }
    }
}

fn page(rows: Option<Vec<PageRow>>, empty: &SharedString) -> PageData {
    match rows {
        Some(rows) => PageData {
            status: PageStatus::Ready,
            empty: empty.clone(),
            rows: ModelRc::new(VecModel::from(rows)),
            ..PageData::default()
        },
        None => PageData::default(),
    }
}

fn entry_by_id<'a>(config: &'a Value, collection: &str, id: &str) -> Option<&'a Value> {
    config
        .get(collection)?
        .as_array()?
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
}

fn name_by_id<'a>(config: &'a Value, collection: &str, id: &str) -> Option<&'a str> {
    entry_by_id(config, collection, id)?.get("name")?.as_str()
}

fn rule_enabled(rule: &Rule, dns: bool) -> bool {
    rule.enabled
        && if dns {
            rule.dns_effect().is_some()
        } else {
            rule.route_action().is_some()
        }
}

fn rule_auto_selection(config: &Value, dns: bool) -> (bool, Vec<AutoSelectPin>) {
    let auto_enabled = polaris_store::auto_select::enabled(config);
    let pins = if !dns && !auto_enabled {
        Vec::<AutoSelectPin>::deserialize(&config[polaris_store::auto_select::PINS_KEY])
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    (auto_enabled, pins)
}

fn rules(
    config: &Value,
    sources: &[&Value],
    dns: bool,
    copy: &Copy,
    lang: Lang,
    needs_resources: &mut bool,
) -> Option<Vec<PageRow>> {
    let plane = if dns { "dns" } else { "route" };
    let (auto_enabled, pins) = rule_auto_selection(config, dns);
    sources
        .iter()
        .copied()
        .map(|source| {
            let rule: Rule = serde_json::from_value(source.clone()).ok()?;
            let toggle_state = rule_toggle_state(&rule, plane);
            let enabled = rule_enabled(&rule, dns);
            if enabled && !*needs_resources {
                *needs_resources = rule_conditions(&rule)
                    .iter()
                    .any(|c| c.depends_on_rule_set_files());
            }
            let conditions = if let Some(conditions) = &rule.conditions {
                conditions
                    .iter()
                    .flat_map(|condition| condition.values.iter().map(String::as_str))
                    .collect()
            } else {
                rule.values.iter().map(String::as_str).collect::<Vec<_>>()
            };
            let (title, values) = match rule.remarks.as_deref().filter(|text| !text.is_empty()) {
                Some(remark) => (remark.into(), conditions.join(" · ")),
                None => (
                    conditions
                        .first()
                        .copied()
                        .unwrap_or(rule.type_field.as_id())
                        .into(),
                    conditions
                        .iter()
                        .skip(1)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(" · "),
                ),
            };
            let profile = rule.network_profile_id.as_deref().map(|id| {
                name_by_id(config, "networkProfiles", id).unwrap_or(copy.unnamed_network.as_str())
            });
            let mut detail = match (values.is_empty(), profile) {
                (true, Some(profile)) => profile.to_owned(),
                (false, Some(profile)) => format!("{values} · {profile}"),
                _ => values,
            };
            let destination = if dns {
                dns_rule_destination(config, &rule, lang, false)
            } else {
                traffic_rule_destination(config, &rule, auto_enabled, &pins, lang, false)
            };
            if !destination.is_empty() {
                if !detail.is_empty() {
                    detail.push('\n');
                }
                detail.push_str(&destination);
            }
            let value = if !enabled || dns {
                copy.state(enabled)
            } else {
                rule.route_action()
                    .map(|action| copy.action(action))
                    .unwrap_or_default()
            };
            Some(PageRow {
                id: rule.id.into(),
                title,
                tag: SharedString::default(),
                detail: detail.into(),
                value,
                action: if toggle_state.is_some() {
                    copy.toggle.clone()
                } else {
                    SharedString::default()
                },
                checked: enabled,
            })
        })
        .collect()
}

pub(super) fn inspect_published_rule(
    owner: &AppRuntime,
    section: RoutingSection,
    id: &str,
    saved_revision: &str,
    saved_version: &str,
    stage_revision: &str,
) -> SharedString {
    project_unlocked_ui_view(|| -> Result<_, ()> {
        let revision = saved_revision.parse::<u64>().map_err(|_| ())?;
        let config = owner.config();
        let (saved, current) = config.published_config().ok_or(())?;
        if current != revision || config_version(&saved) != saved_version {
            return Ok(None);
        }
        // Inspect the same saved + draft projection as the rule list and editor.
        let (effective, stage) = effective_routing_snapshot(owner, &saved).map_err(|_| ())?;
        if stage_revision.parse::<u64>() != Ok(stage) {
            return Ok(None);
        }
        let detail = project_inspection(
            &saved,
            effective.as_ref(),
            section,
            id,
            Platform::current(),
            runtime_lang(Some(owner)),
        );
        if config.saved_revision() != revision || config.staged_settings_revision() != Some(stage) {
            return Ok(None);
        }
        Ok(detail)
    })
    .ok()
    .flatten()
    .unwrap_or_default()
}

fn project_inspection(
    saved: &Value,
    effective: Option<&Value>,
    section: RoutingSection,
    id: &str,
    platform: Platform,
    lang: Lang,
) -> Option<SharedString> {
    let collection = match section {
        RoutingSection::Traffic => "trafficRules",
        RoutingSection::Dns => "dnsRules",
        _ => return None,
    };
    let config = effective.unwrap_or(saved);
    let source = entry_by_id(config, collection, id)?;
    let rule: Rule = serde_json::from_value(source.clone()).ok()?;
    let profile_id = rule
        .network_profile_id
        .as_deref()
        .filter(|id| !id.is_empty());
    let profile = profile_id.and_then(|id| entry_by_id(config, NETWORK_PROFILES, id));
    let staged = effective.is_some()
        && (entry_by_id(saved, collection, id) != Some(source)
            || profile_id.and_then(|id| entry_by_id(saved, NETWORK_PROFILES, id)) != profile);
    let dns = section == RoutingSection::Dns;
    let effect = if dns {
        dns_rule_destination(config, &rule, lang, true)
    } else {
        let (auto_enabled, pins) = rule_auto_selection(config, false);
        traffic_rule_destination(config, &rule, auto_enabled, &pins, lang, true)
    };
    Some(inspect_rule(
        profile, rule, &effect, staged, section, platform, lang,
    ))
}

fn inspect_rule(
    profile: Option<&Value>,
    mut rule: Rule,
    effect: &str,
    staged: bool,
    section: RoutingSection,
    platform: Platform,
    lang: Lang,
) -> SharedString {
    let enabled = rule_enabled(&rule, section == RoutingSection::Dns);
    let t = |key| super::words(lang, "rules", key);
    let labels = &super::locale_catalog(lang)["rules"];
    let effect_label = t(if section == RoutingSection::Dns {
        "dnsEffect"
    } else {
        "routeEffect"
    });
    let conditions = rule_conditions(&rule);
    let match_all = rule.combine_mode == Some(CombineMode::And);
    let applies = polaris_config_engine::user_config::rules::retain_supported_process_conditions(
        &mut rule,
        platform == Platform::Android,
    );
    let mut lines = Vec::new();
    if staged {
        lines.push(super::words(lang, "home", "stagedOnlyBadge").to_owned());
    }
    if !enabled {
        lines.push(t("disabledBadge").to_owned());
    } else if !applies {
        lines.push(t("ruleUnavailable").to_owned());
    }
    lines.push(t("conditions").to_owned());
    if conditions.len() > 1 {
        lines.push(t(if match_all { "combineAnd" } else { "combineOr" }).to_owned());
    }
    for condition in &conditions {
        let kind = condition.type_field.as_id();
        if conditions.len() == 1 && condition.values.is_empty() {
            lines.push(t("noConditions").to_owned());
        } else {
            let name = editor::condition_title(platform, kind, labels, lang);
            let values = if section == RoutingSection::Traffic
                && platform == Platform::Android
                && condition.type_field == RuleType::ProcessPath
            {
                let mut packages: Vec<_> = condition
                    .values
                    .iter()
                    .map(String::as_str)
                    .filter(|value| is_android_package_name(value))
                    .collect();
                if packages.len() != condition.values.len() {
                    packages.push(t("conditionUnavailable"));
                }
                packages.join("\n")
            } else if editor::condition_supported(section, platform, kind, &condition.values) {
                condition.values.join(" · ")
            } else {
                t("conditionUnavailable").to_owned()
            };
            lines.push(format!("{name}\n{values}"));
        }
    }
    if !effect.is_empty() {
        lines.push(format!("{effect_label}\n{effect}"));
    }
    // A rule and its network profile can be edited independently. Describe
    // the selected draft, never a match from a previous live publication.
    if rule
        .network_profile_id
        .as_deref()
        .is_some_and(|id| !id.is_empty())
    {
        let t = |key: &str| labels["networkProfile"][key].as_str().unwrap_or_default();
        match profile {
            Some(profile) => {
                let name = profile["name"].as_str().unwrap_or_default();
                let message = if profile["enabled"] == false {
                    format!("{name} · {}", t("badgeDisabledTip"))
                } else {
                    t("badgeTipNoSource").replace("{{name}}", name)
                };
                lines.push(message);
            }
            None => lines.push(t("badgeMissingTip").to_owned()),
        }
    }
    lines.join("\n\n").into()
}

fn dns_rule_destination(config: &Value, rule: &Rule, lang: Lang, show_action: bool) -> String {
    let legacy;
    let effect = match &rule.effects {
        Some(effects) => effects.dns.as_ref(),
        None => {
            legacy = rule.dns_effect();
            legacy.as_ref()
        }
    };
    let Some(effect) = effect else {
        return String::new();
    };
    if let Some(action) = &effect.action {
        return editor::dns_action_summary(config, action, lang);
    }
    let key = match (effect.answer_mode, effect.resolver) {
        (RuleDnsAnswerMode::FakeIp, _) => "dnsActionFakeIp",
        (_, RuleDnsResolver::Direct) => "dnsResolverDirect",
        (_, RuleDnsResolver::Proxy) => "dnsResolverProxy",
        (_, RuleDnsResolver::Inherit) => "dnsResolverInherit",
    };
    let resolver = super::words(lang, "rules", key);
    if show_action && effect.answer_mode == RuleDnsAnswerMode::Real {
        format!(
            "{} · {resolver}",
            super::words(lang, "rules", "dnsAnswerReal")
        )
    } else {
        resolver.to_owned()
    }
}

fn traffic_rule_destination(
    config: &Value,
    rule: &Rule,
    auto_enabled: bool,
    pins: &[AutoSelectPin],
    lang: Lang,
    show_action: bool,
) -> String {
    let (action, node, automatic) = match &rule.effects {
        Some(effects) => {
            let Some(effect) = effects
                .route
                .as_ref()
                .filter(|effect| !effect.resolution_only)
            else {
                return String::new();
            };
            (
                effect.action,
                effect.target_server_id.as_deref(),
                effect.target_auto_select.as_ref(),
            )
        }
        None => (
            rule.action,
            rule.target_server_id.as_deref(),
            rule.target_auto_select.as_ref(),
        ),
    };
    if action != RuleAction::Proxy {
        // Enabled rows already show their action in the row's state column.
        if !show_action && rule.enabled && rule.route_action().is_some() {
            return String::new();
        }
        let key = if action == RuleAction::Direct {
            "targetDirect"
        } else {
            "targetBlock"
        };
        return super::words(lang, "rules", key).to_owned();
    }
    if let Some(target) = automatic {
        let target = if auto_enabled {
            editor::auto_scope_label(config, target, lang)
        } else {
            pin_from(pins, target)
                .and_then(|id| name_by_id(config, "servers", id))
                .unwrap_or_else(|| super::words(lang, "autoSelect", "pendingNode"))
                .to_owned()
        };
        return if show_action {
            format!("{} {target}", super::words(lang, "rules", "targetProxyTo"))
        } else {
            target
        };
    }
    if let Some(id) = node {
        let name = name_by_id(config, "servers", id)
            .unwrap_or_else(|| super::words(lang, "rules", "targetMissing"));
        return format!("{} {name}", super::words(lang, "rules", "targetProxyTo"));
    }
    super::words(lang, "rules", "targetDefaultProxy").to_owned()
}

// Scene and DNS collections are staged together. A newly staged row has
// no saved identity for a single-row toggle or deletion.
fn entity_rows(
    saved: &Value,
    effective: Option<&Value>,
    key: &str,
    lang: Lang,
    project: impl Fn(&Value) -> Option<PageRow>,
) -> Option<Vec<PageRow>> {
    let Some(items) = effective.unwrap_or(saved).get(key) else {
        return Some(Vec::new());
    };
    let ids = effective.map(|_| {
        saved[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["id"].as_str())
            .collect::<std::collections::HashSet<_>>()
    });
    items
        .as_array()?
        .iter()
        .map(|item| {
            let mut row = project(item)?;
            if ids
                .as_ref()
                .is_some_and(|ids| !ids.contains(row.id.as_str()))
            {
                row.action = SharedString::default();
                row.value = super::words(lang, "home", "stagedOnlyBadge").into();
            }
            Some(row)
        })
        .collect()
}

type ReferenceEntries = Vec<(SharedString, Vec<SharedString>)>;

// Preserve each reference label, including any line breaks inside it.
fn group_reference(groups: &mut ReferenceEntries, title: &str, label: &str) {
    if let Some((_, entries)) = groups.iter_mut().find(|(name, _)| name == title) {
        entries.push(label.into());
    } else {
        groups.push((title.into(), vec![label.into()]));
    }
}

fn reference_model(groups: ReferenceEntries) -> ModelRc<ReferenceGroup> {
    if groups.is_empty() {
        return ModelRc::default();
    }
    let rows = groups
        .into_iter()
        .map(|(title, entries)| ReferenceGroup {
            title,
            entries: ModelRc::new(VecModel::from(entries)),
        })
        .collect::<Vec<_>>();
    ModelRc::new(VecModel::from(rows))
}

fn project(saved: &Value, effective: Option<&Value>, copy: &Copy, lang: Lang) -> RoutingPages {
    let config = effective.unwrap_or(saved);
    let traffic = configured_rules_in_order(config, "route");
    let dns = configured_rules_in_order(config, "dns");
    let labels = &super::locale_catalog(lang)["rules"];
    let mut profile_references = HashMap::<&str, [usize; 2]>::new();
    for (plane, rules) in [traffic.as_deref(), dns.as_deref()].into_iter().enumerate() {
        for rule in rules.into_iter().flatten() {
            if let Some(id) = rule["networkProfileId"].as_str() {
                profile_references.entry(id).or_default()[plane] += 1;
            }
        }
    }
    let networks = entity_rows(saved, effective, NETWORK_PROFILES, lang, |network| {
        let network: NetworkProfile = serde_json::from_value(network.clone()).ok()?;
        let ssids = network
            .criteria
            .ssids
            .iter()
            .map(String::as_str)
            .filter(|name| is_valid_wifi_ssid(name))
            .collect::<Vec<_>>()
            .join(" · ");
        let ssids = if ssids.is_empty() {
            copy.ssid_missing.as_str()
        } else {
            &ssids
        };
        let [route, dns] = profile_references
            .get(network.id.as_str())
            .copied()
            .unwrap_or_default();
        let references = entity::text(&labels["networkProfile"]["refs"])
            .replace("{{route}}", &route.to_string())
            .replace("{{dns}}", &dns.to_string());
        Some(PageRow {
            id: network.id.into(),
            title: network.name.into(),
            tag: SharedString::default(),
            detail: format!("{ssids}\n{references}").into(),
            value: copy.state(network.enabled),
            action: copy.toggle.clone(),
            checked: network.enabled,
        })
    });
    let dns_settings = &super::locale_catalog(lang)["settings"]["dns"];
    let dns_references = entity::dns_reference_index(config);
    let dns_entities = |key: &str, server: bool| {
        let rows = entity_rows(saved, effective, key, lang, |row| {
            let id = row["id"].as_str()?;
            let name = if server {
                entity::dns_server_name(config, id, lang)
            } else {
                row["name"].as_str()
            }
            .unwrap_or(id);
            let mut detail = Vec::new();
            let mut tag = "";
            if server {
                let (kind, endpoint) = entity::dns_server_description(config, row, lang);
                tag = kind;
                if !endpoint.is_empty() {
                    detail.push(endpoint);
                }
            } else {
                let mode = if row["mode"] == "race" {
                    "groupRace"
                } else {
                    "groupFallback"
                };
                detail.push(entity::text(&dns_settings[mode]).to_owned());
                let members = row["members"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>();
                let count = entity::text(&labels["dnsWorkspace"]["memberCount"])
                    .replace("{{count}}", &members.len().to_string());
                if members.is_empty() {
                    detail.push(count);
                } else {
                    let names = members
                        .iter()
                        .take(3)
                        .map(|id| entity::dns_server_name(config, id, lang).unwrap_or(id))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let more = if members.len() > 3 { " …" } else { "" };
                    detail.push(format!("{count} · {names}{more}"));
                }
                if let Some(id) = row["fallbackServerId"].as_str().filter(|id| !id.is_empty()) {
                    let name = entity::dns_server_name(config, id, lang).map_or_else(
                        || entity::text(&labels["dnsActionMissingServer"]).replace("{{id}}", id),
                        str::to_owned,
                    );
                    detail.push(format!(
                        "{} · {name}",
                        entity::text(&dns_settings["groupFallbackServer"])
                    ));
                }
            }
            let enabled = row["enabled"].as_bool() != Some(false);
            Some(PageRow {
                id: id.into(),
                title: name.into(),
                tag: tag.into(),
                detail: detail.join(" · ").into(),
                value: SharedString::default(),
                action: if server && entity::protected_dns_server(id) {
                    SharedString::default()
                } else {
                    copy.toggle.clone()
                },
                checked: enabled,
            })
        });
        // Project links in the same row order and from the same effective config as the switches.
        let references = rows
            .iter()
            .flatten()
            .map(|row| {
                let refs = dns_references.get(&(server, row.id.as_str()));
                let count = refs.map_or(0, |items| items.len());
                let summary = if count == 0 {
                    super::words(lang, "resources", "unreferenced").to_owned()
                } else {
                    entity::text(&labels["dnsWorkspace"]["referenceCount"])
                        .replace("{{count}}", &count.to_string())
                };
                let mut details = summary.clone();
                let mut groups = Vec::new();
                for &(kind, name) in refs.into_iter().flatten() {
                    let label = entity::dns_reference_label(dns_settings, kind, name);
                    if copy.mobile {
                        let section = match kind {
                            "resourceRefDefault" => &labels["chainDefault"],
                            "resourceRefGroup" => &labels["dnsWorkspace"]["groupsTab"],
                            "resourceRefServer" => &labels["dnsWorkspace"]["serversTab"],
                            _ => &super::locale_catalog(lang)["mobileRules"]["seg"]["dns"],
                        };
                        group_reference(
                            &mut groups,
                            entity::text(section),
                            if kind == "resourceRefDefault" {
                                &label
                            } else {
                                name
                            },
                        );
                    } else {
                        details.push('\n');
                        details.push_str(&label);
                    }
                }
                DnsReferences {
                    groups: reference_model(groups),
                    count: count as i32,
                    summary: summary.into(),
                    details: details.into(),
                }
            })
            .collect::<Vec<_>>();
        (rows, ModelRc::new(VecModel::from(references)))
    };
    let (servers, dns_server_references) = dns_entities("dnsServers", true);
    let (groups, dns_group_references) = dns_entities("dnsServerGroups", false);
    let builtin_count = builtin_geo_rulesets().len();
    let mut needs_resources = false;
    RoutingPages {
        traffic: page(
            traffic.and_then(|sources| {
                rules(config, &sources, false, copy, lang, &mut needs_resources)
            }),
            &copy.no_rules,
        ),
        dns: page(
            dns.and_then(|sources| rules(config, &sources, true, copy, lang, &mut needs_resources)),
            &copy.no_rules,
        ),
        dns_server_references,
        dns_group_references,
        dns_servers: page(
            servers,
            &super::words(lang, "mobileRules", "dnsServersEmpty").into(),
        ),
        dns_groups: page(
            groups,
            &entity::text(&labels["dnsWorkspace"]["groupsEmpty"]).into(),
        ),
        networks: page(networks, &copy.no_networks),
        rules_need_resources: needs_resources,
        missing_resource_tip: super::words(lang, "rules", "resourceMissingTip").into(),
        open_resources_label: super::words(lang, "appAdd", "gotoResources").into(),
        // Source tabs count configured entries, not the files that passed inspection.
        builtin_resource_count: builtin_count as i32,
        resource_count: (builtin_count + config["ruleResources"].as_array().map_or(0, Vec::len))
            as i32,
        resources: RoutingResourcePage {
            status: PageStatus::Loading,
            ..RoutingResourcePage::default()
        },
        ..RoutingPages::default()
    }
}

/// Execute only Plan-admitted changes to the publication the user saw.
pub(crate) async fn toggle(
    owner: &AppRuntime,
    section: RoutingSection,
    id: &str,
    expected_enabled: bool,
    saved_revision: u64,
    saved_version: &str,
) -> WriteResult {
    let rule_stage = if let Some(scope) = rule_scope(section) {
        let plane = if section == RoutingSection::Traffic {
            "route"
        } else {
            "dns"
        };
        let (saved, revision) = owner.config().published_config().ok_or("RULE_CONFLICT")?;
        if revision != saved_revision || config_version(&saved) != saved_version {
            return Err("RULE_CONFLICT");
        }
        let mut effective = saved.clone();
        let staged =
            overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
        if rule_state(&effective, plane, id) != Some(expected_enabled) {
            return Err("RULE_CONFLICT");
        }
        if rule_state(&saved, plane, id) != Some(expected_enabled) {
            if !is_staged_rule_toggle(&saved, &effective, plane, id, expected_enabled) {
                return Err("CONFIG_WRITE_PENDING");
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
                .ok_or("RULE_CONFLICT")?;
            if owner.config().saved_revision() != revision {
                return Err("RULE_CONFLICT");
            }
            discard_runtime_staged_settings(
                owner,
                staged.revision,
                StagedSettingsDiscard::Field(field),
            )
            .map_err(staged_write_error)?;
            return Ok(WriteReceipt::Reverted);
        }
        Some(EditorStage::RoutingFromSnapshot(scope, staged.revision))
    } else {
        None
    };
    if section == RoutingSection::Applications && id == "appRoutingEnabled" {
        let (saved, revision) = owner.config().published_config().ok_or("RULE_CONFLICT")?;
        if revision != saved_revision || config_version(&saved) != saved_version {
            return Err("RULE_CONFLICT");
        }
        let mut effective = saved.clone();
        let staged =
            overlay_runtime_staged_settings(owner, &mut effective).map_err(staged_write_error)?;
        let displayed = effective[id].as_bool() != Some(false);
        if displayed != expected_enabled {
            return Err("RULE_CONFLICT");
        }
        if displayed != (saved[id].as_bool() != Some(false)) {
            let field = staged
                .fields
                .into_iter()
                .find(|field| field.path() == id)
                .ok_or("RULE_CONFLICT")?;
            if owner.config().saved_revision() != revision {
                return Err("RULE_CONFLICT");
            }
            discard_runtime_staged_settings(
                owner,
                staged.revision,
                StagedSettingsDiscard::Field(field),
            )
            .map_err(staged_write_error)?;
            return Ok(WriteReceipt::Reverted);
        }
    }
    let stage = match section {
        RoutingSection::Networks => EditorStage::Scene(scene_stage_revision(owner)?),
        RoutingSection::Applications if id == "appRoutingEnabled" => {
            EditorStage::Routing(StagedRoutingScope::Application)
        }
        _ => rule_stage.ok_or("RULE_INVALID")?,
    };
    let config = owner.config();
    let (result, edit) = config
        .prepare_config_edit(|candidate| {
            if config.saved_revision() != saved_revision
                || config_version(candidate) != saved_version
            {
                return Decision::Skip(Err("RULE_CONFLICT"));
            }
            let result = match section {
                RoutingSection::Traffic => {
                    toggle_rule_in_candidate(candidate, "route", id, expected_enabled)
                }
                RoutingSection::Dns => {
                    toggle_rule_in_candidate(candidate, "dns", id, expected_enabled)
                }
                RoutingSection::Networks => toggle_network(candidate, id, expected_enabled),
                RoutingSection::Applications if id == "appRoutingEnabled" => {
                    let enabled =
                        candidate.get("appRoutingEnabled").and_then(Value::as_bool) != Some(false);
                    if enabled == expected_enabled {
                        candidate["appRoutingEnabled"] = Value::Bool(!enabled);
                        Ok(())
                    } else {
                        Err("RULE_CONFLICT")
                    }
                }
                _ => Err("RULE_INVALID"),
            };
            if result.is_ok() {
                Decision::Write(result)
            } else {
                Decision::Skip(result)
            }
        })
        .map_err(|_| "CONFIG_WRITE_FAILED")?;
    result?;
    let edit = edit.ok_or("RULE_CONFLICT")?;
    apply_editor_write(owner, &edit, stage).await
}

fn configured_rule<'a>(config: &'a Value, plane: &str, id: &str) -> Option<&'a Value> {
    configured_rules_in_order(config, plane)?
        .into_iter()
        .find(|rule| rule["id"] == id)
}

fn rule_state(config: &Value, plane: &str, id: &str) -> Option<bool> {
    let rule = serde_json::from_value(configured_rule(config, plane, id)?.clone()).ok()?;
    rule_toggle_state(&rule, plane)
}

fn is_staged_rule_toggle(
    saved: &Value,
    effective: &Value,
    plane: &str,
    id: &str,
    shown: bool,
) -> bool {
    let mut toggled = saved.clone();
    if toggle_rule_in_candidate(&mut toggled, plane, id, !shown).is_err() {
        return false;
    }
    let order = if plane == "route" {
        "routeRuleOrder"
    } else {
        "dnsRuleOrder"
    };
    let Some(next) = configured_rule(&toggled, plane, id) else {
        return false;
    };
    // Discarding a draft is only an undo when that field carries the switch
    // change alone. A pending condition, target, or placement must survive.
    configured_rule(effective, plane, id) == Some(next) && effective[order] == toggled[order]
}

fn toggle_network(
    config: &mut Value,
    id: &str,
    expected_enabled: bool,
) -> Result<(), &'static str> {
    let profile = config
        .get_mut("networkProfiles")
        .and_then(Value::as_array_mut)
        .and_then(|profiles| {
            profiles
                .iter_mut()
                .find(|candidate| candidate.get("id").and_then(Value::as_str) == Some(id))
        })
        .ok_or("RULE_CONFLICT")?;
    let current: NetworkProfile =
        serde_json::from_value(profile.clone()).map_err(|_| "RULE_INVALID")?;
    if current.enabled != expected_enabled {
        return Err("RULE_CONFLICT");
    }
    // The exact SSID array and every referencing rule remain untouched.
    profile["enabled"] = Value::Bool(!expected_enabled);
    Ok(())
}

fn missing_resource_rows(
    config: &Value,
    plane: &str,
    available: &mut impl FnMut(&RuleCondition, bool) -> bool,
) -> Vec<String> {
    let dns = plane == "dns";
    configured_rules_in_order(config, plane)
        .unwrap_or_default()
        .into_iter()
        .map(|source| {
            let Ok(rule) = Rule::deserialize(source) else {
                return String::new();
            };
            if rule_enabled(&rule, dns)
                && rule_conditions(&rule)
                    .iter()
                    .any(|condition| !available(condition, dns))
            {
                rule.id
            } else {
                String::new()
            }
        })
        .collect()
}

/// Run the dependency read and any resource library inspection on the existing worker.
pub(crate) struct ResourceReceipt {
    revision: u64,
    version: String,
    staged_revision: u64,
    missing_traffic: Vec<String>,
    missing_dns: Vec<String>,
    // Outer None leaves the library model alone. Inner None is a failed library read.
    library: Option<Option<Vec<RuleResourceListItem>>>,
}

pub(crate) fn read_resources(owner: &AppRuntime) -> Option<ResourceReceipt> {
    read_resource_state(owner, true)
}

pub(crate) fn read_resource_warnings(owner: &AppRuntime) -> Option<ResourceReceipt> {
    read_resource_state(owner, false)
}

fn read_resource_state(owner: &AppRuntime, library: bool) -> Option<ResourceReceipt> {
    let (mut config, revision) = owner.config().published_config()?;
    let version = config_version(&config);
    let staged = overlay_runtime_staged_settings(owner, &mut config).ok()?;
    let (missing_traffic, missing_dns) = referenced_resource_check(owner.config().dir(), &config)
        .map_or_else(Default::default, |mut available| {
            (
                missing_resource_rows(&config, "route", &mut available),
                missing_resource_rows(&config, "dns", &mut available),
            )
        });
    Some(ResourceReceipt {
        revision,
        version,
        staged_revision: staged.revision,
        missing_traffic,
        missing_dns,
        library: library.then(|| inspect_resources_for_config(owner, config)),
    })
}

// Keep the badge preview short. The scrollable card uses all names from the
// same publication, including those too long for the hover preview.
fn resource_reference_text(
    builtin: bool,
    refs: &[RuleResourceRef],
    count_label: &str,
    lang: Lang,
    mobile: bool,
) -> (SharedString, SharedString, ModelRc<ReferenceGroup>) {
    let mut groups = Vec::new();
    let catalog = super::locale_catalog(lang);
    let baseline = super::words(lang, "resources", "refSystemBaseline");
    if refs.is_empty() {
        let text = match (builtin, mobile) {
            (true, true) => {
                group_reference(
                    &mut groups,
                    entity::text(&catalog["resources"]["refKind"]["system"]),
                    baseline,
                );
                super::words(lang, "resources", "smartRouting")
            }
            (true, false) => baseline,
            (false, _) => super::words(lang, "resources", "unreferenced"),
        };
        return (text.into(), text.into(), reference_model(groups));
    }
    let mut summary = count_label.replace("{{count}}", &refs.len().to_string());
    if builtin && !mobile {
        summary = format!("{baseline}\n{summary}");
    }
    let mut preview = summary.clone();
    let mut details = summary;
    for (index, reference) in refs.iter().enumerate() {
        let name = entity::resource::reference_label(reference, lang);
        if index < 5 && name.chars().count() <= 96 {
            preview.push('\n');
            preview.push_str(name);
        }
        if mobile {
            let section = if reference.kind == "dns" {
                &catalog["mobileRules"]["seg"]["dns"]
            } else {
                &catalog["resources"]["refKind"][reference.kind.as_str()]
            };
            group_reference(&mut groups, entity::text(section), name);
        } else {
            details.push('\n');
            details.push_str(name);
        }
    }
    (preview.into(), details.into(), reference_model(groups))
}

// During file inspection the current draft already determines names, origins
// and grouping. No file access, reference scans or last-version rows here.
fn configured_resource_page(ui: &Dashboard, config: &Value, lang: Lang) -> RoutingResourcePage {
    let external = ui.invoke_routing_text(RoutingText::ResourceExternal);
    let builtin = ui.invoke_routing_text(RoutingText::ResourceBuiltin);
    let mut entries = Vec::new();
    for resource in config["ruleResources"].as_array().into_iter().flatten() {
        let (Some(id), Some(title), Some(category)) = (
            resource["id"].as_str(),
            resource["name"].as_str(),
            resource["category"].as_str(),
        ) else {
            return RoutingResourcePage {
                status: PageStatus::Loading,
                ..Default::default()
            };
        };
        entries.push((
            category.to_owned(),
            RoutingResourceRow {
                id: id.into(),
                title: title.into(),
                origin: external.clone(),
                ..Default::default()
            },
        ));
    }
    for rule in builtin_geo_rulesets() {
        let category = match rule.category {
            GeoCategory::Geosite => "geosite",
            GeoCategory::Geoip => "geoip",
        };
        entries.push((
            category.to_owned(),
            RoutingResourceRow {
                id: builtin_id_for(&rule.tag).into(),
                title: rule.tag.into(),
                builtin: true,
                origin: builtin.clone(),
                ..Default::default()
            },
        ));
    }
    resource_page(ui, lang, entries, PageStatus::Loading)
}

fn resource_page(
    ui: &Dashboard,
    lang: Lang,
    mut entries: Vec<(String, RoutingResourceRow)>,
    status: PageStatus,
) -> RoutingResourcePage {
    let mobile = ui.get_viewport().mobile;
    if !mobile {
        entries.sort_by_cached_key(|(_, row)| row.title.to_lowercase());
    }
    let rows = |filter: Option<bool>| {
        // First occurrence after filtering determines card order. Mobile
        // combines categories with the same display label (including lite).
        let mut groups: Vec<(&str, Vec<RoutingResourceRow>)> = Vec::new();
        for (category, row) in &entries {
            if filter.is_some_and(|builtin| row.builtin != builtin) {
                continue;
            }
            let label = match category.as_str() {
                "geoip" | "geoip-lite" => "GeoIP",
                "geosite" | "geosite-lite" => "Geosite",
                _ => super::words(lang, "resources", "categoryCustom"),
            };
            let key = if mobile { label } else { category.as_str() };
            if let Some((_, group)) = groups.iter_mut().find(|(name, _)| *name == key) {
                group.push(row.clone());
            } else {
                let mut first = row.clone();
                first.group = label.into();
                groups.push((key, vec![first]));
            }
        }
        let mut rows = Vec::new();
        for (_, mut group) in groups {
            let count = group.len();
            group[0].group_count = count as i32;
            group[count - 1].group_end = true;
            rows.append(&mut group);
        }
        ModelRc::new(VecModel::from(rows))
    };
    RoutingResourcePage {
        status,
        empty: ui.invoke_routing_text(RoutingText::ResourcesEmpty),
        all: rows(None),
        builtin: rows(Some(true)),
        external: rows(Some(false)),
        ..Default::default()
    }
}

pub(crate) fn publish_resources(
    ui: &Dashboard,
    owner: &AppRuntime,
    receipt: ResourceReceipt,
) -> bool {
    let Some((config, revision)) = owner.config().published_config() else {
        return false;
    };
    if revision != receipt.revision
        || config_version(&config) != receipt.version
        || owner.config().staged_settings_revision() != Some(receipt.staged_revision)
    {
        return false;
    }
    let lang = runtime_lang(Some(owner));
    let prior = ui.get_routing_pages();
    let mut current = prior.clone();
    if current.saved_revision != receipt.revision.to_string()
        || current.saved_version != receipt.version
        || current.staged_revision != receipt.staged_revision.to_string()
    {
        // The resource write may have published a new configuration before
        // the window's next config observation. One view turn owns both.
        let Ok(effective) = effective_routing(owner, &config) else {
            return false;
        };
        current = project(&config, effective.as_ref(), &Copy::read(ui, lang), lang);
        current.saved_revision = revision.to_string().into();
        current.saved_version = receipt.version.as_str().into();
        current.staged_revision = receipt.staged_revision.to_string().into();
    }
    let warning_model = |ids: Vec<String>| {
        ModelRc::new(VecModel::from(
            ids.into_iter().map(SharedString::from).collect::<Vec<_>>(),
        ))
    };
    current.resources = match receipt.library {
        Some(Some(items)) => {
            let t = |key| ui.invoke_routing_text(key);
            let builtin = t(RoutingText::ResourceBuiltin);
            let external = t(RoutingText::ResourceExternal);
            let reference_count = t(RoutingText::ResourceReferences);
            let mobile = ui.get_viewport().mobile;
            let mut entries = Vec::with_capacity(items.len());
            let now = now_ms();
            for item in items {
                let (reference_preview, references, reference_groups) = resource_reference_text(
                    item.builtin,
                    &item.references,
                    &reference_count,
                    lang,
                    mobile,
                );
                let row = RoutingResourceRow {
                    id: item.resource.id.into(),
                    title: item.resource.name.into(),
                    origin: if item.builtin { &builtin } else { &external }.clone(),
                    builtin: item.builtin,
                    size: if item.file_exists {
                        super::home_details::format_bytes(item.resource.size.into()).into()
                    } else {
                        "—".into()
                    },
                    updated: resource_updated_at(&item.resource.downloaded_at, now, lang),
                    available: item.file_exists,
                    reference_count: item.references.len() as i32,
                    reference_preview,
                    references,
                    reference_groups,
                    ..RoutingResourceRow::default()
                };
                entries.push((item.resource.category, row));
            }
            resource_page(ui, lang, entries, PageStatus::Ready)
        }
        Some(None) => RoutingResourcePage::default(),
        None => current.resources,
    };
    current.resources.missing_traffic = warning_model(receipt.missing_traffic);
    current.resources.missing_dns = warning_model(receipt.missing_dns);
    if owner.config().saved_revision() != revision
        || owner.config().staged_settings_revision() != Some(receipt.staged_revision)
    {
        return false;
    }
    retain_page_rows(&prior, &mut current);
    if current.resources.status == PageStatus::Ready {
        for (old, new) in [
            (&prior.resources.all, &mut current.resources.all),
            (&prior.resources.builtin, &mut current.resources.builtin),
            (&prior.resources.external, &mut current.resources.external),
        ] {
            retain_identified_rows(old, new, |row| &row.id);
        }
    }
    super::retain_rows(
        &prior.resources.missing_traffic,
        &mut current.resources.missing_traffic,
    );
    super::retain_rows(
        &prior.resources.missing_dns,
        &mut current.resources.missing_dns,
    );
    ui.set_routing_pages(current);
    true
}

fn resource_updated_at(value: &str, now: u64, lang: Lang) -> SharedString {
    let Some(updated) = rfc3339_to_epoch_ms(value) else {
        return "—".into();
    };
    let hours = now.saturating_sub(updated) / 3_600_000;
    let (key, count) = match hours {
        0 => return super::words(lang, "common", "relJustNow").into(),
        1..=23 => ("relHoursAgo", hours),
        24..=47 => return super::words(lang, "common", "relYesterday").into(),
        _ => ("relDaysAgo", hours / 24),
    };
    super::words(lang, "common", key)
        .replace("{{count}}", &count.to_string())
        .into()
}

pub(crate) async fn refresh_resource(
    owner: &AppRuntime,
    id: String,
    saved_revision: u64,
    saved_version: &str,
    on_progress: &(dyn Fn(Value) + Sync),
) -> Result<(), String> {
    let (config, revision) = owner.config().published_config().ok_or("RULE_CONFLICT")?;
    if revision != saved_revision || config_version(&config) != saved_version {
        return Err("RULE_CONFLICT".to_owned());
    }
    let receipt = Box::pin(refresh_resource_for_runtime(
        owner,
        &config,
        id,
        on_progress,
    ))
    .await
    .ok_or("RULE_RESOURCE_DOWNLOAD_FAILED")?;
    if receipt.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(receipt
            .get("errorCode")
            .and_then(Value::as_str)
            .unwrap_or("RULE_RESOURCE_DOWNLOAD_FAILED")
            .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use slint::Model;

    #[cfg(target_os = "linux")]
    #[test]
    fn configured_resource_rows_have_the_final_grouping_before_inspection() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        let cfg = json!({"ruleResources":[
            {"id":"z","name":"Zulu","category":"geosite-lite"},
            {"id":"a","name":"alpha","category":"geosite-lite"}
        ]});
        let page = configured_resource_page(&ui, &cfg, Lang::EnUS);
        assert_eq!(page.status, PageStatus::Loading);
        assert_eq!(page.all.row_count(), builtin_geo_rulesets().len() + 2);
        assert_eq!(page.external.row_data(0).unwrap().id, "a");
        assert_eq!(page.external.row_data(1).unwrap().id, "z");
        assert_eq!(page.all.row_data(0).unwrap().group_count, 2);
        assert!(page
            .builtin
            .iter()
            .all(|r| r.builtin && !r.available && r.size.is_empty()));
        ui.set_viewport(polaris_slint_desktop_surface::ApplicationViewport {
            mobile: true,
            ..Default::default()
        });
        let page = configured_resource_page(&ui, &cfg, Lang::EnUS);
        assert_eq!(page.external.row_data(0).unwrap().id, "z");
        assert_eq!(
            page.all.row_data(0).unwrap().group_count,
            page.builtin.row_data(0).unwrap().group_count + 2
        );
        assert_eq!(
            page.all.row_data(2).unwrap().id,
            builtin_id_for("geosite-cn")
        );
    }

    #[test]
    fn routing_refresh_keeps_the_model_only_for_the_same_ordered_ids() {
        let row = |id: &str, title: &str| PageRow {
            id: id.into(),
            title: title.into(),
            ..Default::default()
        };
        let current = ModelRc::new(VecModel::from(vec![
            row("one", "First"),
            row("two", "Second"),
        ]));
        let mut next = ModelRc::new(VecModel::from(vec![
            row("one", "Renamed"),
            row("two", "Second"),
        ]));
        retain_identified_rows(&current, &mut next, |row| &row.id);
        assert_eq!(next, current);
        assert_eq!(current.row_data(0).unwrap().title, "Renamed");

        let mut reordered = ModelRc::new(VecModel::from(vec![
            row("two", "Second"),
            row("one", "First"),
        ]));
        retain_identified_rows(&current, &mut reordered, |row| &row.id);
        assert_ne!(reordered, current);
        assert_eq!(current.row_data(0).unwrap().id, "one");
        assert_eq!(reordered.row_data(0).unwrap().id, "two");
    }

    #[test]
    fn only_enabled_rules_with_a_missing_dependency_get_a_warning() {
        let config = json!({
            "trafficRules": [
                {"id":"one","enabled":true,"action":"direct","type":"geosite","values":["CN"],
                 "conditions":[{"type":"geosite","values":["CN"]},{"type":"ruleSet","values":["res:removed"]}]},
                {"id":"off","enabled":false,"action":"proxy","type":"ruleSet","values":["res:removed"]},
                {"id":"two","enabled":true,"action":"proxy","type":"geoip","values":["US"]}
            ],
            "dnsRules":[{"id":"dns","enabled":true,"action":"proxy","type":"ruleSet","values":["res:removed"],
                "effects":{"dns":{"action":{"type":"server","serverId":"east"}}}}]
        });
        let mut available =
            |condition: &RuleCondition, _| condition.resource_ids().all(|id| id != "removed");
        assert_eq!(
            missing_resource_rows(&config, "route", &mut available),
            ["one", "", ""]
        );
        assert_eq!(
            missing_resource_rows(&config, "dns", &mut available),
            ["dns"]
        );
    }

    #[test]
    fn resource_card_keeps_references_beyond_the_hover_preview() {
        let mut refs: Vec<_> = (1..=7)
            .map(|i| RuleResourceRef {
                kind: "route".into(),
                id: i.to_string(),
                label: format!("Rule {i}"),
                app_builtin: None,
            })
            .collect();
        refs[1].label = "界".repeat(97);
        let (preview, details, _) =
            resource_reference_text(false, &refs, "{{count}} rules", Lang::EnUS, false);
        assert_eq!(preview.as_str(), "7 rules\nRule 1\nRule 3\nRule 4\nRule 5");
        assert_eq!(
            details.lines().skip(1).collect::<Vec<_>>(),
            refs.iter().map(|r| r.label.as_str()).collect::<Vec<_>>()
        );
        refs[2].kind = "dns".into();
        let (_, count, groups) =
            resource_reference_text(false, &refs, "{{count}} rules", Lang::EnUS, true);
        assert_eq!(count, "7 rules");
        assert_eq!(groups.row_count(), 2);
        let traffic = groups.row_data(0).unwrap().entries;
        assert_eq!(traffic.row_count(), 6);
        assert_eq!(traffic.row_data(1).unwrap(), refs[1].label.as_str());
        assert_eq!(traffic.row_data(5).unwrap(), "Rule 7");
        assert_eq!(
            groups.row_data(1).unwrap().entries.row_data(0).unwrap(),
            "Rule 3"
        );
    }

    #[test]
    fn routing_inspection_resolves_only_the_requested_plane_and_effective_rule() {
        let saved = json!({
            "networkProfiles": [{"id":"office","name":"Office"}],
            "servers": [{"id": "east", "name": "Node East"}],
            "trafficRules": [{
                "id": "route", "networkProfileId": "office", "type": "domain", "values": ["example.org"], "enabled": true,
                "action": "proxy", "targetServerId": "east", "combineMode": "and", "conditions": [
                    {"type": "domain", "values": ["example.org"]},
                    {"type": "domainSuffix", "values": ["example.org"]},
                    {"type": "processPath", "values": ["org.example.app", "/Applications/example"]}
                ]
            }],
            "dnsServers": [{"id": "resolver", "name": "Resolver East", "type": "https"}],
            "dnsRules": [{
                "id": "dns", "type": "domain", "values": ["example.org"], "enabled": true,
                "action": "proxy", "conditions": [
                    {"type": "domain", "values": ["example.org"]},
                    {"type": "domainSuffix", "values": ["example.net"]}
                ],
                "effects": {"dns": {"enabled": true, "action": {"type": "server", "serverId": "resolver"}}}
            }]
        });
        let inspect = |effective: Option<&Value>, section, id: &str, platform| {
            project_inspection(&saved, effective, section, id, platform, Lang::EnUS)
        };
        let android = inspect(None, RoutingSection::Traffic, "route", Platform::Android).unwrap();
        assert!(android.contains("Match All"));
        assert!(android.contains("Domain\nexample.org"));
        assert!(android.contains("Domain Suffix\nexample.org"));
        assert!(android.contains("Apps\norg.example.app"));
        assert!(android.contains("This condition is unavailable"));
        assert!(!android.contains("/Applications/example"));
        assert!(android.contains("Traffic Routing\nProxy → Node East"));

        let ios = inspect(None, RoutingSection::Traffic, "route", Platform::Ios).unwrap();
        assert!(ios.contains("This condition is unavailable"));
        assert!(!ios.contains("org.example.app"));
        assert!(ios.contains("This rule does not apply on this device"));
        assert!(!android.contains("This rule does not apply on this device"));
        assert!(inspect(None, RoutingSection::Dns, "route", Platform::Ios).is_none());

        assert!(android.contains("Applies only when the “Office” profile matches"));
        let mut effective = saved.clone();
        effective["networkProfiles"][0]["name"] = json!("Updated");
        let renamed = inspect(
            Some(&effective),
            RoutingSection::Traffic,
            "route",
            Platform::Android,
        )
        .unwrap();
        assert!(renamed.starts_with("Unsaved") && renamed.contains("Updated"));
        assert!(!renamed.contains("Office"));
        effective["trafficRules"][0]["combineMode"] = json!("or");
        let traffic = inspect(
            Some(&effective),
            RoutingSection::Traffic,
            "route",
            Platform::Ios,
        )
        .unwrap();
        assert!(!traffic.contains("This rule does not apply on this device"));
        effective["trafficRules"][0]["networkProfileId"] = json!("gone");
        let missing = inspect(
            Some(&effective),
            RoutingSection::Traffic,
            "route",
            Platform::Ios,
        )
        .unwrap();
        assert!(missing.contains("profile was deleted"));

        effective["dnsRules"][0]["effects"]["dns"]["enabled"] = json!(false);
        let dns = inspect(Some(&effective), RoutingSection::Dns, "dns", Platform::Ios).unwrap();
        assert!(dns.starts_with("Unsaved\n\nDisabled"));
        assert!(dns.contains("Match Any"));
        assert!(dns.contains("DNS Resolution\nServer · Resolver East"));
    }

    #[test]
    fn routing_pages_show_saved_targets_and_references() {
        let mut config = json!({
            "autoSelectEnabled": true,
            "servers": [{"id": "node-east", "name": "Node East", "subscriptionId": "sub-east"}],
            "subscriptions": [{"id": "sub-east", "name": "East subscription"}],
            "networkProfiles": [{"id": "office", "name": "Office", "match": {"ssids": ["Office Wi-Fi"]}}],
            "trafficRules": [
                {"id": "node", "type": "domain", "values": ["example.org"], "enabled": true,
                    "action": "proxy", "targetServerId": "node-east", "networkProfileId": "office"},
                {"id": "auto", "type": "domain", "values": ["example.net"], "enabled": false,
                    "action": "proxy", "effects": {"route": {"enabled": false, "action": "proxy",
                        "targetAutoSelect": {"scope": "subscription", "subscriptionId": "sub-east"}}}}
            ],
            "dnsServers": [
                {"id": "hosts", "name": "Overrides", "type": "hosts"},
                {"id": "east", "name": "Resolver East", "type": "https",
                 "endpoint": {"host":"dns.example.org","port":8443,"path":"/resolve?private=1"},
                 "outbound": {"type":"node","nodeId":"node-east"}}
            ],
            "dnsServerGroups": [
                {"id": "resolvers", "name": "Office Resolvers", "mode": "fallback",
                    "members": ["east"], "fallbackServerId": "east"}
            ],
            "dnsRules": [
                {"id": "dns-hosts", "type": "domain", "values": ["example.org"], "enabled": true,
                    "action": "proxy", "networkProfileId": "office", "effects": {"dns": {"action": {
                        "type": "hostsFirst", "hostsServerId": "hosts",
                        "fallback": {"type": "group", "groupId": "resolvers"}}}}},
                {"id": "dns-east", "type": "domain", "values": ["example.net"], "enabled": false,
                    "action": "proxy", "networkProfileId": "office", "effects": {"dns": {
                        "enabled": false, "action": {"type": "server", "serverId": "east"}}}}
            ]
        });
        let mut copy = Copy {
            mobile: false,
            no_rules: "".into(),
            no_networks: "".into(),
            unnamed_network: "".into(),
            toggle: "Toggle".into(),
            enabled: "Enabled".into(),
            disabled: "Disabled".into(),
            ssid_missing: "".into(),
            direct: "Direct".into(),
            proxy: "Proxy".into(),
            block: "Block".into(),
        };
        let pages = project(&config, None, &copy, Lang::EnUS);
        assert_eq!(pages.resource_count as usize, builtin_geo_rulesets().len());
        assert_eq!(pages.builtin_resource_count, pages.resource_count);
        assert_eq!(pages.resources.status, PageStatus::Loading);
        assert!(!pages.rules_need_resources);
        let node = pages.traffic.rows.row_data(0).unwrap();
        assert!(node.detail.contains("Node East"));
        let auto = pages.traffic.rows.row_data(1).unwrap();
        assert!(auto.detail.contains("East subscription"));
        assert!(!auto.checked);
        let hosts = pages.dns.rows.row_data(0).unwrap();
        assert!(hosts.detail.contains("Hosts First · Overrides"));
        assert!(hosts.detail.contains("Server Group · Office Resolvers"));
        let resolver = pages.dns.rows.row_data(1).unwrap();
        assert!(resolver.detail.contains("Server · Resolver East"));
        assert!(!resolver.checked);
        let group = pages.dns_groups.rows.row_data(0).unwrap();
        assert!(group.detail.contains("1 members · Resolver East"));
        assert!(group
            .detail
            .contains("After All Members Fail · Resolver East"));
        let group_refs = pages.dns_group_references.row_data(0).unwrap();
        assert_eq!(group_refs.count, 1);
        assert!(group_refs.details.contains("dns-hosts"));
        let east = pages.dns_servers.rows.row_data(1).unwrap();
        // A member that also acts as the fallback refers to the resolver only once.
        let east_refs = pages.dns_server_references.row_data(1).unwrap();
        assert_eq!(east_refs.count, 2);
        assert_eq!(east_refs.details.matches("Office Resolvers").count(), 1);
        let mut mobile_config = config.clone();
        mobile_config["dnsDefaults"] = json!({"directServerId": "east"});
        let dns_rules = mobile_config["dnsRules"].as_array_mut().unwrap();
        dns_rules[1]["remarks"] = " Zulu ".into();
        for (id, name) in [
            ("dns-alpha", "Alpha"),
            ("dns-blank-first", ""),
            ("dns-blank-last", "  "),
            ("dns-duplicate", " Alpha "),
        ] {
            let mut rule = dns_rules[1].clone();
            rule["id"] = id.into();
            rule["remarks"] = name.into();
            dns_rules.push(rule);
        }
        copy.mobile = true;
        let mobile = project(&mobile_config, None, &copy, Lang::EnUS);
        copy.mobile = false;
        let refs = mobile.dns_server_references.row_data(1).unwrap();
        assert_eq!(refs.count, 6);
        let groups = refs.groups.iter().collect::<Vec<_>>();
        assert_eq!(
            groups
                .iter()
                .map(|group| group.title.as_str())
                .collect::<Vec<_>>(),
            ["DNS", "Server Groups", "Default"]
        );
        assert_eq!(
            groups[0].entries.iter().collect::<Vec<_>>(),
            ["Zulu", "Alpha", "dns-blank-first", "dns-blank-last"]
        );
        assert_eq!(groups[1].entries.row_data(0).unwrap(), "Office Resolvers");
        assert!(groups[2].entries.row_data(0).unwrap().contains("Direct"));
        assert!(!east.detail.contains("references"));
        assert_eq!(east.tag, "DoH · H2");
        assert_eq!(pages.dns_servers.rows.row_data(0).unwrap().tag, "Hosts");
        assert!(east.detail.contains("dns.example.org:8443/resolve"));
        assert!(east.detail.contains("Node East"));
        assert!(!east.detail.contains("private"));
        let scene = pages.networks.rows.row_data(0).unwrap();
        assert!(scene.detail.contains("Used by 1 traffic and 2 DNS rules"));

        let saved = serde_json::json!({"dnsServers": [{"id": "east"}]});
        let pending = project(&saved, Some(&config), &copy, Lang::EnUS);
        for row in [
            pending.networks.rows.row_data(0).unwrap(),
            pending.dns_servers.rows.row_data(0).unwrap(),
            pending.dns_groups.rows.row_data(0).unwrap(),
        ] {
            assert!(row.action.is_empty());
            assert_eq!(row.value, "Unsaved");
        }
        assert_eq!(
            pending.dns_servers.rows.row_data(1).unwrap().action,
            "Toggle"
        );

        config["dnsRules"][0]["type"] = json!("ruleSet");
        config["dnsRules"][0]["values"] = json!(["res:local"]);
        assert!(project(&config, None, &copy, Lang::EnUS).rules_need_resources);

        config["autoSelectEnabled"] = json!(false);
        config["ruleResources"] = json!([{"id": "custom"}]);
        config["autoSelectPins"] = json!([
            {"target": {"scope": "subscription", "subscriptionId": "sub-east"},
             "serverId": "node-east"}
        ]);
        let pages = project(&config, None, &copy, Lang::EnUS);
        assert_eq!(
            pages.resource_count as usize,
            builtin_geo_rulesets().len() + 1
        );
        assert_eq!(pages.resource_count - pages.builtin_resource_count, 1);
        let auto = pages.traffic.rows.row_data(1).unwrap();
        assert!(auto.detail.ends_with("Node East"));
        assert!(!auto.checked);
    }
}
