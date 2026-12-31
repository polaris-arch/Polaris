//! Catalog and filter state for the application routing page.
pub(super) mod categories;

use categories::Categories;
use std::collections::{HashMap, HashSet};

use polaris_config_engine::user_config::{
    app_rules_preset::{all_presets_dto, builtin_preset_count, is_builtin_preset, AppPresetDto},
    proxy_mode::ProxyModeType,
    CustomAppPreset,
};
use polaris_helper_proto::Platform;
use polaris_slint_desktop_surface::{
    ApplicationCatalog, ApplicationCatalogGroup, ApplicationCatalogRow, ApplicationMatch,
    ApplicationPage, CategoryAction, CategoryCopy, Dashboard, PageRow, PolicyChoice, PolicyGroup,
    RoutingAppBadge, RoutingSection, RoutingSelectedCondition,
};
use serde::Deserialize;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelExt, ModelRc, SharedString, VecModel};

use crate::{
    i18n::{runtime_lang, Lang},
    runtime::{proxy::ProxyStatus, AppRuntime},
    slint_host::{
        catalog::SlintSavedNodes, locale_catalog, network_settings::effective_mode, words,
    },
};

use super::{
    editor::Choices,
    entity::{app_icon, builtin_preset_label},
    name_by_id,
};

const ALL: &str = "";

pub(super) fn effective_takeover(
    status: &ProxyStatus,
    config: &Value,
    platform: Platform,
) -> Option<ProxyModeType> {
    if status.running {
        status.applied_proxy_mode_type
    } else {
        Some(effective_mode(config, platform))
    }
}

pub(super) fn process_scope_limited(effective_mode: Option<ProxyModeType>) -> bool {
    effective_mode.is_some_and(|mode| !mode.is_tun())
}

pub(super) fn match_note(platform: Platform, process_limited: bool, lang: Lang) -> &'static str {
    match platform {
        Platform::Ios => words(lang, "mobileRules", "customAppMatchIos"),
        Platform::Linux | Platform::Mac | Platform::Win if process_limited => {
            words(lang, "rules", "processScopeNote")
        }
        _ => "",
    }
}

pub(in crate::slint_host) fn release_catalog_if_loaded(ui: &Dashboard) {
    let catalog = ui.get_application_catalog();
    if catalog.ready {
        release_catalog(ui, catalog.total);
    }
}

fn release_catalog(ui: &Dashboard, total: i32) {
    // Keep category IDs for the mobile filter reset, but release the icons,
    // filtered rows and the full node list used by the policy picker.
    ui.set_application_catalog_groups(ModelRc::default());
    ui.set_application_catalog_search_empty(false);
    ui.set_application_catalog(ApplicationCatalog {
        total,
        categories: ui.get_application_catalog().categories,
        ..Default::default()
    });
}

pub(super) fn publish(
    ui: &Dashboard,
    saved: &Value,
    config: &Value,
    owner: &AppRuntime,
    process_limited: bool,
) {
    let platform = Platform::current();
    let mobile = matches!(platform, Platform::Android | Platform::Ios);
    let lang = runtime_lang(Some(owner));
    let t = |key| words(lang, "appPolicy", key);
    let mut seen = HashSet::new();
    let custom = config["customAppPresets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| CustomAppPreset::deserialize(row).ok())
        .filter(|preset| {
            // Match the first definition used for editing and routing, even
            // when an older backup contains two definitions for one ID.
            !is_builtin_preset(&preset.id)
                && seen.insert(preset.id.clone())
                && (!mobile || has_local_match(platform, preset))
        });
    // Other routing tabs only display the count. Defer disk icon reads, policy
    // choices and row models until the application directory is visible.
    if ui.get_page() != ApplicationPage::Routing
        || ui.get_routing_section() != RoutingSection::Applications
    {
        release_catalog(ui, (builtin_preset_count() + custom.count()) as i32);
        return;
    }
    let preferences = Categories::read(saved);
    let mut by_category = HashMap::<String, Vec<ApplicationCatalogRow>>::new();
    for id in preferences.ids() {
        by_category.insert(id, Vec::new());
    }
    let (policy_groups, group_by_policy) = policy_choices(saved, lang);
    let mut counts = [0; 4];
    let mut rules = HashMap::new();
    for row in config["appRules"].as_array().into_iter().flatten() {
        if let Some(id) = row["appId"].as_str() {
            rules.entry(id).or_insert(row);
        }
    }
    let saved_ids: HashSet<_> = saved["customAppPresets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["id"].as_str())
        .collect();
    let edit = ui.get_routing_rule_copy().edit;
    let mut total = 0;
    let mut has_enabled_process_rule = false;
    let presets = all_presets_dto()
        .into_iter()
        .map(|preset| (preset, true))
        .chain(custom.map(|preset| (AppPresetDto::from(&preset), false)));
    for (preset, builtin) in presets {
        let group = preferences
            .category(&preset.id, &preset.category)
            .to_owned();
        let category = preferences.label(lang, &group);
        let rows = by_category.entry(group.clone()).or_default();
        let rule = rules.get(preset.id.as_str()).copied();
        if !preset.process_names.is_empty() && rule.is_some_and(|rule| rule["enabled"] == true) {
            has_enabled_process_rule = true;
        }
        let mut entry = project(
            owner,
            lang,
            platform,
            process_limited,
            (preset, builtin),
            category,
            rule,
        );
        entry.row.action = edit.clone();
        entry.row.value = policy_label(config, rule, lang);
        entry.badge.policy_editable = builtin || saved_ids.contains(entry.badge.id.as_str());
        let enabled = rule.is_none_or(|r| r["enabled"] != false);
        let id = if enabled {
            policy_id(rule)
        } else {
            String::new()
        };
        if enabled && !matches!(id.as_str(), "direct" | "block") {
            entry.proxy_label = locale_catalog(lang)["appPolicy"]["action"]["proxy"]
                .as_str()
                .unwrap_or_default()
                .into();
        }
        counts[summary_bucket(rule, &id)] += 1;
        entry.badge.policy_group = group_by_policy
            .get(id.as_str())
            .cloned()
            .unwrap_or_default();
        entry.badge.policy_id = id.into();
        rows.push(entry);
        total += 1;
    }
    let mut categories = by_category.into_iter().collect::<Vec<_>>();
    sort_catalog(&mut categories, &preferences, lang);
    let mut choices = Choices::default();
    choices.push(ALL, category_label(lang, "all"));
    let groups = categories
        .into_iter()
        .map(|(id, rows)| {
            let label = preferences.label(lang, &id);
            choices.push(&id, label);
            ApplicationCatalogGroup {
                built_in: categories::is_builtin(&id),
                label: label.into(),
                id: id.into(),
                rows: model(rows),
            }
        })
        .collect::<Vec<_>>();
    ui.set_category_labels(model(
        groups.iter().map(|group| group.label.clone()).collect(),
    ));
    ui.set_category_copy(category_copy(lang));
    let counts_labels = &locale_catalog(lang)["appPolicy"]["summary"];
    let summary_labels = [
        t("followGlobal"),
        counts_labels["node"].as_str().unwrap_or_default(),
        counts_labels["direct"].as_str().unwrap_or_default(),
        counts_labels["block"].as_str().unwrap_or_default(),
    ];
    let (summary, summary_parts) = if mobile {
        Default::default()
    } else {
        let mut parts = vec![format!(
            "{} {}",
            total,
            words(lang, "rules", "appCountUnit")
        )];
        parts.extend(
            summary_labels
                .into_iter()
                .zip(counts)
                .map(|(label, count)| format!("{label} {count}")),
        );
        (
            parts.join(" · ").into(),
            model(parts.into_iter().map(SharedString::from).collect()),
        )
    };
    let (mobile_summary_labels, mobile_summary_counts, mobile_match_help, mobile_close) = if mobile
    {
        (
            model(summary_labels.into_iter().map(SharedString::from).collect()),
            model(counts.to_vec()),
            words(lang, "mobileRules", "matchDetailsLabel").into(),
            words(lang, "common", "close").into(),
        )
    } else {
        Default::default()
    };
    let match_note = match_note(platform, process_limited, lang);
    let (process_notice, switch_to_tun) = if process_limited && has_enabled_process_rule {
        let mut notice = format!("{match_note} {}", t("processResourceFallback"));
        if effective_mode(saved, platform).is_tun() {
            notice.push(' ');
            notice.push_str(words(lang, "home", "pendingSavedStillNeedsApply"));
            (notice, "")
        } else {
            let action = locale_catalog(lang)["settings"]["proxyMode"]["switchToTun"]
                .as_str()
                .unwrap_or_default();
            (notice, action)
        }
    } else {
        Default::default()
    };
    ui.set_application_catalog(ApplicationCatalog {
        ready: true,
        master_label: ui
            .invoke_routing_text(polaris_slint_desktop_surface::RoutingText::AppRouting),
        master_enabled: config["appRoutingEnabled"].as_bool() != Some(false),
        total,
        groups: model(groups),
        off_note: t("offNote").into(),
        categories: choices.model(),
        search_label: t("search").into(),
        search_placeholder: words(lang, "common", "search").into(),
        category_label: t("categoryFilter").into(),
        empty_label: t("empty").into(),
        empty_search_hint: words(lang, "connections", "emptySearchHint").into(),
        conditions_label: words(lang, "rules", "conditions").into(),
        match_note: match_note.into(),
        process_notice: process_notice.into(),
        switch_to_tun: switch_to_tun.into(),
        cards_label: locale_catalog(lang)["appPolicy"]["view"]["cards"]
            .as_str()
            .unwrap_or_default()
            .into(),
        list_label: locale_catalog(lang)["appPolicy"]["view"]["list"]
            .as_str()
            .unwrap_or_default()
            .into(),
        view_label: t("viewAria").into(),
        policy_label: t("policy").into(),
        target_label: t("target").into(),
        policy_groups: model(policy_groups),
        summary,
        summary_parts,
        mobile_summary_labels,
        mobile_summary_counts,
        mobile_match_help,
        mobile_close,
        mobile_platform_note: match platform {
            Platform::Ios => words(lang, "mobileRules", "appRoutingMatchNoteIos"),
            Platform::Android => words(lang, "mobileRules", "appRoutingMatchNote"),
            _ => "",
        }
        .into(),
    });
    let category = ui.get_application_catalog_category();
    let categories = ui.get_application_catalog().categories;
    let index = categories
        .ids
        .iter()
        .position(|id| id == category)
        .unwrap_or(0);
    if index == 0 && !category.is_empty() {
        ui.set_application_catalog_category("".into());
    }
    ui.set_application_catalog_category_index(index as i32);
    publish_filter(ui);
}

fn project(
    owner: &AppRuntime,
    lang: Lang,
    platform: Platform,
    process_limited: bool,
    (preset, builtin): (AppPresetDto, bool),
    category: &str,
    rule: Option<&Value>,
) -> ApplicationCatalogRow {
    let name = if builtin {
        builtin_preset_label(locale_catalog(lang), &preset.label_key)
    } else if preset.label_key.is_empty() {
        &preset.id
    } else {
        &preset.label_key
    };
    let identities: &[String] = match platform {
        Platform::Ios => &[],
        Platform::Android => &preset.package_names,
        _ => &preset.process_names,
    };
    let mut detail = Vec::from([category]);
    let identity_note = match platform {
        Platform::Android
            if rule.is_some_and(|rule| rule["enabled"] == true && rule["action"] == "direct")
                && !identities.is_empty() =>
        {
            words(lang, "mobileRules", "matchDirectShort")
        }
        Platform::Android if !identities.is_empty() => {
            words(lang, "mobileRules", "matchPackageShort")
        }
        Platform::Android | Platform::Ios => "",
        _ if !identities.is_empty() && process_limited => words(lang, "rules", "processScopeNote"),
        _ => "",
    };
    if !identity_note.is_empty() {
        detail.push(identity_note);
    }
    let (conditions, process_preview, identity_text) =
        if matches!(platform, Platform::Android | Platform::Ios) {
            (
                ModelRc::default(),
                SharedString::default(),
                identities.join(" · "),
            )
        } else {
            let preview = identities[..identities.len().min(2)].join(", ");
            let matches = [
                ("geosite", preset.geosite_tags.as_slice()),
                ("geoip", preset.geoip_tags.as_slice()),
                ("process", identities),
            ]
            .into_iter()
            .flat_map(|(kind, values)| {
                values.iter().map(move |value| ApplicationMatch {
                    kind: kind.into(),
                    value: value.as_str().into(),
                })
            })
            .collect::<Vec<_>>();
            let accessible = matches
                .iter()
                .map(|item| format!("{} {}", item.kind, item.value))
                .collect::<Vec<_>>()
                .join(" · ");
            (model(matches), preview.into(), accessible)
        };
    if !identity_text.is_empty() {
        detail.push(&identity_text);
    }
    let localized_rules = &locale_catalog(lang)["rules"];
    let domain = localized_rules["cat"]["domain"]
        .as_str()
        .unwrap_or_default();
    let ip = localized_rules["types"]["geoip"]["name"]
        .as_str()
        .unwrap_or_default();
    let mobile = matches!(platform, Platform::Android | Platform::Ios);
    let identity_label = if mobile {
        "Android"
    } else {
        localized_rules["cat"]["process"]
            .as_str()
            .unwrap_or_default()
    };
    let match_types = [
        (identity_label, identities),
        (domain, preset.geosite_tags.as_slice()),
        (ip, preset.geoip_tags.as_slice()),
    ]
    .into_iter()
    .filter(|(_, values)| !values.is_empty())
    .collect::<Vec<_>>();
    let shown_types = if mobile { 1 } else { 2 };
    let match_summary = if match_types.is_empty() {
        match platform {
            Platform::Ios => "",
            Platform::Android => words(lang, "mobileRules", "matchTrafficOnlyShort"),
            _ => category,
        }
        .to_owned()
    } else {
        match_types
            .iter()
            .take(shown_types)
            .map(|(label, _)| *label)
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let mobile_match_detail = if mobile && (platform != Platform::Ios || !match_types.is_empty()) {
        let detail_key = match platform {
            Platform::Ios => "appRoutingMatchNoteIos",
            _ if identities.is_empty() && builtin => "matchPresetNoPackageDetail",
            _ if identities.is_empty() => "matchCustomDetail",
            _ if rule.is_some_and(|rule| rule["enabled"] == true && rule["action"] == "direct") => {
                "matchDirectDetail"
            }
            _ => "matchPackageDetail",
        };
        let mut lines = match_types
            .iter()
            .map(|(label, values)| format!("{label} · {}", values.join(" · ")))
            .collect::<Vec<_>>();
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(words(lang, "mobileRules", detail_key).to_owned());
        lines.join("\n")
    } else {
        String::new()
    };
    let search = format!(
        "{} {} {} {} {}",
        category,
        preset.id,
        preset.label_key,
        name,
        identities.join(" ")
    )
    .to_lowercase();
    let icon = preset
        .icon_url
        .as_deref()
        .map_or_else(Default::default, |source| app_icon::read(owner, source));
    let symbol = if preset.emoji.is_empty() {
        name.trim()
            .chars()
            .next()
            .map_or_else(String::new, |letter| letter.to_uppercase().to_string())
    } else {
        preset.emoji
    };
    ApplicationCatalogRow {
        row: PageRow {
            id: preset.id.as_str().into(),
            title: name.into(),
            detail: detail.join(" · ").into(),
            ..PageRow::default()
        },
        badge: RoutingAppBadge {
            id: preset.id.into(),
            symbol: symbol.into(),
            icon,
            removable: !builtin,
            ..RoutingAppBadge::default()
        },
        match_summary: match_summary.into(),
        extra_matches: match_types.len().saturating_sub(shown_types) as i32,
        mobile_match_detail: mobile_match_detail.into(),
        neutral_policy: rule.is_none_or(|rule| rule["enabled"] == false),
        conditions,
        process_preview,
        proxy_label: SharedString::default(),
        search: search.into(),
    }
}

fn policy_choices(saved: &Value, lang: Lang) -> (Vec<PolicyGroup>, HashMap<String, SharedString>) {
    let mut choices = Choices::default();
    super::editor::extend_traffic_targets(
        &mut choices,
        saved,
        &locale_catalog(lang)["rules"],
        lang,
    );
    let choices = choices.model();
    let options = choices
        .ids
        .iter()
        .zip(choices.labels.iter())
        .map(|(id, label)| PolicyChoice {
            id,
            label,
            ..Default::default()
        });
    let Some(catalog) = SlintSavedNodes::project(saved) else {
        return (
            vec![PolicyGroup {
                choices: model(options.collect()),
                ..Default::default()
            }],
            HashMap::new(),
        );
    };
    let tabs = &locale_catalog(lang)["nodes"]["tab"];
    let mut groups = vec![
        (String::new(), "", Vec::new()),
        (
            "auto:manual".to_owned(),
            tabs["manual"].as_str().unwrap_or_default(),
            Vec::new(),
        ),
        (
            "auto:mesh".to_owned(),
            tabs["mesh"].as_str().unwrap_or_default(),
            Vec::new(),
        ),
    ];
    let subscriptions: HashMap<_, _> = catalog
        .subscriptions
        .iter()
        .enumerate()
        .map(|(index, sub)| (sub.id.as_str(), index + groups.len()))
        .collect();
    groups.extend(catalog.subscriptions.iter().map(|sub| {
        (
            format!("auto:subscription:{}", sub.id),
            sub.name.as_str(),
            Vec::new(),
        )
    }));
    let group_by_node: HashMap<_, _> = catalog
        .nodes
        .iter()
        .map(|node| {
            let index = node
                .subscription_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .and_then(|id| subscriptions.get(id).copied())
                .unwrap_or_else(|| 1 + usize::from(node.endpoint));
            (node.id.as_str(), index)
        })
        .collect();
    let mut group_by_policy = HashMap::new();
    for item in options {
        let id = &item.id;
        let group = if let Some(node) = id.strip_prefix("node:") {
            group_by_node.get(node).copied()
        } else {
            groups
                .iter()
                .position(|(group_id, _, _)| group_id == id.as_str())
        };
        let (group_id, _, group_choices) = &mut groups[group.unwrap_or(0)];
        if !group_id.is_empty() {
            group_by_policy.insert(id.to_string(), group_id.as_str().into());
        }
        group_choices.push(item);
    }
    let groups = groups
        .into_iter()
        .filter_map(|(id, label, choices)| {
            (!choices.is_empty()).then(|| PolicyGroup {
                id: id.into(),
                label: label.into(),
                choices: model(choices),
            })
        })
        .collect();
    (groups, group_by_policy)
}

fn policy_id(rule: Option<&Value>) -> String {
    let Some(rule) = rule else {
        return "proxy".into();
    };
    match rule["action"].as_str() {
        Some(action @ ("direct" | "block")) => action.into(),
        _ => match rule["targetAutoSelect"]["scope"].as_str() {
            Some("subscription") => rule["targetAutoSelect"]["subscriptionId"]
                .as_str()
                .map(|id| format!("auto:subscription:{id}"))
                .unwrap_or_default(),
            Some(scope) => format!("auto:{scope}"),
            None => rule["targetServerId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map_or_else(|| "proxy".into(), |id| format!("node:{id}")),
        },
    }
}

fn summary_bucket(rule: Option<&Value>, id: &str) -> usize {
    if rule.is_some_and(|rule| rule["enabled"] == true) {
        match id {
            "direct" => 2,
            "block" => 3,
            _ if id.starts_with("node:") || id.starts_with("auto:") => 1,
            _ => 0,
        }
    } else {
        0
    }
}

// Compare the labels users see, using the selected UI language even if the OS differs.
// The filter and its sections share this order. The unfiltered choice stays first.
fn sort_catalog(
    categories: &mut [(String, Vec<ApplicationCatalogRow>)],
    preferences: &Categories,
    lang: Lang,
) {
    let locale: icu_locale_core::Locale = lang.code().parse().expect("valid UI language tag");
    let collator = icu_collator::Collator::try_new(locale.into(), Default::default())
        .expect("compiled collation data for UI languages");
    let rank = |id: &str| {
        preferences
            .order()
            .iter()
            .position(|key| key == id)
            .unwrap_or(usize::MAX)
    };
    categories.sort_by(|(a, _), (b, _)| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| collator.compare(preferences.label(lang, a), preferences.label(lang, b)))
            .then_with(|| a.cmp(b))
    });
    for (_, rows) in categories {
        rows.sort_by(|a, b| {
            collator
                .compare(a.row.title.as_str(), b.row.title.as_str())
                .then_with(|| a.badge.id.as_str().cmp(b.badge.id.as_str()))
        });
    }
}

pub(super) fn sorted_ids(preferences: &Categories, lang: Lang) -> Vec<String> {
    let mut groups = preferences
        .ids()
        .into_iter()
        .map(|id| (id, Vec::new()))
        .collect::<Vec<_>>();
    sort_catalog(&mut groups, preferences, lang);
    groups.into_iter().map(|(id, _)| id).collect()
}

fn manager_text(lang: Lang, key: &str) -> &'static str {
    locale_catalog(lang)["appPolicy"]["categoryManager"][key]
        .as_str()
        .unwrap_or_default()
}

fn category_copy(lang: Lang) -> CategoryCopy {
    let label = |key| SharedString::from(manager_text(lang, key));
    CategoryCopy {
        title: label("title"),
        categories: label("categories"),
        applications: label("applications"),
        close: label("close"),
        add: label("add"),
        name: label("name"),
        save: label("save"),
        cancel: label("cancel"),
        rename: label("rename"),
        remove: label("remove"),
        remove_confirm: label("removeConfirm"),
        move_up: label("moveUp"),
        move_down: label("moveDown"),
        reset_order: label("resetOrder"),
        empty_applications: label("emptyApplications"),
        assign: label("assign"),
        r#move: label("move"),
    }
}

fn category_label(lang: Lang, id: &str) -> &str {
    locale_catalog(lang)["appPolicy"]["cat"][id]
        .as_str()
        .unwrap_or(id)
}

pub(super) fn has_local_match(platform: Platform, preset: &CustomAppPreset) -> bool {
    let identities: &[String] = match platform {
        Platform::Ios => &[],
        Platform::Android => &preset.package_names,
        _ => preset.process_names.as_deref().unwrap_or_default(),
    };
    preset
        .geosite_tags
        .iter()
        .chain(&preset.geoip_tags)
        .chain(identities)
        .any(|item| !item.trim().is_empty())
}

pub(super) fn policy_label(config: &Value, rule: Option<&Value>, lang: Lang) -> SharedString {
    let follow = words(lang, "appPolicy", "followGlobal");
    let Some(rule) = rule else {
        return follow.into();
    };
    if rule["enabled"] == false {
        return words(lang, "rules", "disabledBadge").into();
    }
    match rule["action"].as_str() {
        Some(action @ ("direct" | "block")) => locale_catalog(lang)["appPolicy"]["action"][action]
            .as_str()
            .unwrap_or_default()
            .into(),
        _ => {
            let scopes = &locale_catalog(lang)["autoSelect"];
            if let Some(scope) = rule["targetAutoSelect"]["scope"].as_str() {
                let name = if scope == "subscription" {
                    rule["targetAutoSelect"]["subscriptionId"]
                        .as_str()
                        .and_then(|id| name_by_id(config, "subscriptions", id))
                } else {
                    scopes["scopeLabels"][scope].as_str()
                };
                let auto = scopes["auto"].as_str().unwrap_or_default();
                return name.map_or_else(|| auto.into(), |name| format!("{auto} · {name}").into());
            }
            if let Some(id) = rule["targetServerId"].as_str() {
                let label = &locale_catalog(lang)["appPolicy"]["summary"]["node"];
                return name_by_id(config, "servers", id)
                    .or_else(|| label.as_str())
                    .unwrap_or(follow)
                    .into();
            }
            follow.into()
        }
    }
}

fn publish_filter(ui: &Dashboard) {
    let catalog = ui.get_application_catalog();
    let query = ui.get_application_catalog_query().trim().to_lowercase();
    let category = ui.get_application_catalog_category();
    let known = catalog.categories.ids.iter().any(|id| id == category);
    let groups = catalog
        .groups
        .iter()
        .filter(|group| category == ALL || !known || group.id == category)
        .filter_map(|mut group| {
            if !query.is_empty() {
                group.rows = model(
                    group
                        .rows
                        .iter()
                        .filter(|entry| entry.search.contains(query.as_str()))
                        .collect(),
                );
            }
            (group.rows.row_count() != 0).then_some(group)
        })
        .collect::<Vec<_>>();
    ui.set_application_catalog_search_empty(
        groups.is_empty() && !query.is_empty() && catalog.total > 0,
    );
    let previous = ui.get_application_catalog_groups();
    let mut next = model(groups);
    // Rows inside each group are indexed by position in the Slint grid.
    super::super::retain_rows_by(&previous, &mut next, |old, new| {
        old.id == new.id
            && old
                .rows
                .iter()
                .map(|r| r.row.id)
                .eq(new.rows.iter().map(|r| r.row.id))
    });
    if next != previous {
        ui.set_application_catalog_groups(next);
    }
}

// This is a presentation preference. Persist it independently from any rule draft
// and let the normal saved-config publication refresh the catalog.
async fn save_category(
    owner: &AppRuntime,
    lang: Lang,
    action: CategoryAction,
    id: &str,
    value: &str,
) -> Result<(), &'static str> {
    use crate::runtime::config::Decision;
    let _write = owner.proxy.lock_config_write().await.ok_or("unavailable")?;
    let (result, _, _) = owner
        .config()
        .update_with_cleanup_revision(true, |current| {
            let previous = current["appCategories"].clone();
            match categories::edit(current, lang, action, id, value) {
                Ok(()) if current["appCategories"] != previous => Decision::Write(Ok(())),
                result => Decision::Skip(result),
            }
        })
        .map_err(|_| "saveFailed")?;
    result
}

pub(in crate::slint_host) fn attach(
    ui: &Dashboard,
    owner: &std::sync::Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
) {
    let weak = ui.as_weak();
    let owner = std::sync::Arc::downgrade(owner);
    let executor = executor.clone();
    ui.on_category_requested(move |action, id, value| {
        let (Some(ui), Some(owner)) = (weak.upgrade(), owner.upgrade()) else {
            return;
        };
        if ui.get_privacy_covered() || !ui.get_category_manager_open() || ui.get_category_busy() {
            return;
        }
        ui.set_category_busy(true);
        ui.set_category_error("".into());
        let weak = ui.as_weak();
        let (id, value) = (id.to_string(), value.to_string());
        executor.spawn(async move {
            let lang = runtime_lang(Some(&owner));
            let result = save_category(&owner, lang, action, &id, &value).await;
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_category_busy(false);
                if ui.get_category_manager_open() {
                    match result {
                        Ok(()) => ui.set_category_saved(ui.get_category_saved().wrapping_add(1)),
                        Err(key) => ui.set_category_error(manager_text(lang, key).into()),
                    }
                }
            });
        });
    });
    ui.on_routing_application_selected_conditions(|draft| {
        let mut selected = Vec::new();
        for source in draft.application_condition_fields.iter() {
            let Some(field) = usize::try_from(source)
                .ok()
                .and_then(|index| draft.fields.row_data_tracked(index))
            else {
                continue;
            };
            selected.extend(
                super::entity::split_lines(field.text.as_str())
                    .into_iter()
                    .map(|value| RoutingSelectedCondition {
                        source,
                        label: field.label.clone(),
                        value: value.into(),
                    }),
            );
        }
        model(selected)
    });
    ui.on_routing_remove_application_condition(|text, value| {
        text.lines()
            .filter(|line| line.trim() != value.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    });
    let weak = ui.as_weak();
    ui.on_application_catalog_filter_changed(move || {
        let Some(ui) = weak.upgrade() else { return };
        publish_filter(&ui);
    });
}

fn model<T: Clone + 'static>(values: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(values))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(target_os = "linux")]
    #[test]
    fn routing_tab_count_matches_the_directory_without_loading_other_tabs_icons() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = Dashboard::new().unwrap();
        let dir = crate::test_support::TestDir::new("routing-catalog-");
        let owner = AppRuntime::new(dir.to_path_buf()).unwrap();
        let mut config = owner.config().load_full().unwrap();
        config["customAppPresets"] = json!([
            {"id":"custom-one", "name":"Editor", "emoji":"", "processNames":["editor"]},
            {"id":"custom-one", "name":"Other", "emoji":"", "processNames":["other"]},
            {"id":"youtube", "name":"Duplicate", "emoji":""},
            {"id":"missing-name"}
        ]);
        ui.set_page(ApplicationPage::Routing);
        let show = |section| {
            ui.set_routing_section(section);
            publish(&ui, &config, &config, &owner, false);
            ui.get_application_catalog()
        };
        let initial = show(RoutingSection::Traffic);
        assert_eq!(initial.total as usize, builtin_preset_count() + 1);
        assert!(!initial.ready && initial.groups.row_count() == 0);
        ui.set_application_catalog_query("editor".into());
        let loaded = show(RoutingSection::Applications);
        assert!(loaded.ready);
        assert_eq!(loaded.total, initial.total);
        let matches = ui.get_application_catalog_groups();
        assert_eq!(matches.row_count(), 1);
        assert_eq!(matches.row_data(0).unwrap().rows.row_count(), 1);
        let hidden = show(RoutingSection::Dns);
        assert_eq!(hidden.total, initial.total);
        assert!(!hidden.ready);
        assert_eq!(hidden.policy_groups.row_count(), 0);
        assert_eq!(ui.get_application_catalog_groups().row_count(), 0);
    }

    #[test]
    fn application_catalog_sorts_groups_and_rows_in_the_ui_language() {
        let mut categories = ["ai", "game", "video", "tools", "social"].map(|id| {
            let rows = ["游戏", "视频", "工具", "AI"].map(|name| {
                let mut entry = ApplicationCatalogRow::default();
                entry.row.title = name.into();
                entry
            });
            (id.to_owned(), Vec::from(rows))
        });
        for lang in crate::i18n::SUPPORTED {
            sort_catalog(&mut categories, &Categories::read(&json!({})), lang);
            let ids = categories.each_ref().map(|(id, _)| id.as_str());
            match lang {
                Lang::ZhCN => {
                    assert_eq!(ids, ["tools", "social", "video", "game", "ai"]);
                    let titles = categories[0]
                        .1
                        .iter()
                        .map(|row| row.row.title.as_str())
                        .collect::<Vec<_>>();
                    assert_eq!(titles, ["工具", "视频", "游戏", "AI"]);
                }
                Lang::EnUS => assert_eq!(ids, ["ai", "game", "social", "tools", "video"]),
                _ => (),
            }
        }
    }

    #[test]
    fn application_policy_groups_keep_the_choices_and_match_by_id() {
        let saved = json!({
            "autoSelectEnabled": true,
            "subscriptions": [{ "id": "sub", "name": "Subscription" }],
            "servers": [
                { "id": "mine", "name": "Same name", "protocol": "shadowsocks", "subscriptionId": "deleted" },
                { "id": "peer", "name": "Peer", "protocol": "tailscale" },
                { "id": "feed", "name": "Same name", "protocol": "shadowsocks", "subscriptionId": "sub" }
            ]
        });
        let (groups, group_by_policy) = policy_choices(&saved, Lang::EnUS);
        assert_eq!(
            groups[0]
                .choices
                .iter()
                .map(|item| item.id.to_string())
                .collect::<Vec<_>>(),
            ["proxy", "direct", "block", "auto:global"]
        );
        assert_eq!(
            groups
                .iter()
                .map(|group| group.id.as_str())
                .collect::<Vec<_>>(),
            ["", "auto:manual", "auto:mesh", "auto:subscription:sub"]
        );
        assert_eq!(group_by_policy["node:mine"].as_str(), "auto:manual");
        assert_eq!(group_by_policy["node:peer"].as_str(), "auto:mesh");
        assert!(!group_by_policy.contains_key("auto:mesh"));
        assert_eq!(
            group_by_policy["node:feed"].as_str(),
            "auto:subscription:sub"
        );
        assert_eq!(
            group_by_policy["auto:subscription:sub"].as_str(),
            "auto:subscription:sub"
        );
    }

    #[test]
    fn process_condition_warning_uses_the_running_takeover_before_the_saved_mode() {
        let tun_saved = json!({"proxyModeType":"tun"});
        let system_saved = json!({"proxyModeType":"systemProxy"});
        let manual_saved = json!({"proxyModeType":"manual"});
        let mut status = ProxyStatus {
            running: true,
            applied_proxy_mode_type: Some(ProxyModeType::SystemProxy),
            ..Default::default()
        };
        let active = effective_takeover(&status, &tun_saved, Platform::Linux);
        assert_eq!(active, Some(ProxyModeType::SystemProxy));
        assert!(process_scope_limited(active));
        status.applied_proxy_mode_type = Some(ProxyModeType::Manual);
        assert_eq!(
            effective_takeover(&status, &system_saved, Platform::Linux),
            Some(ProxyModeType::Manual)
        );
        status.applied_proxy_mode_type = Some(ProxyModeType::Tun);
        let active = effective_takeover(&status, &manual_saved, Platform::Linux);
        assert_eq!(active, Some(ProxyModeType::Tun));
        assert!(!process_scope_limited(active));
        status.applied_proxy_mode_type = None;
        let unknown = effective_takeover(&status, &manual_saved, Platform::Linux);
        assert_eq!(unknown, None);
        assert!(!process_scope_limited(unknown));
        status.running = false;
        let saved = effective_takeover(&status, &system_saved, Platform::Linux);
        assert!(process_scope_limited(saved));
        assert_eq!(
            effective_takeover(&status, &manual_saved, Platform::Linux),
            Some(ProxyModeType::Manual)
        );
        for platform in [Platform::Android, Platform::Ios] {
            assert_eq!(
                effective_takeover(&status, &manual_saved, platform),
                Some(ProxyModeType::Tun)
            );
        }
    }

    #[test]
    fn manual_order_only_reorders_groups_and_keeps_cards_sorted_by_display_name() {
        let preferences = Categories::read(&json!({
            "appCategories": {"order":["social","tools"],"names":{"tools":"A","social":"Z"}}
        }));
        let mut rows = ["Zulu", "Apple", "Delta"].map(|name| {
            let mut entry = ApplicationCatalogRow::default();
            entry.row.title = name.into();
            entry
        });
        rows.swap(1, 2);
        let mut groups = [
            ("tools".to_owned(), Vec::from(rows)),
            ("social".to_owned(), Vec::new()),
        ];
        sort_catalog(&mut groups, &preferences, Lang::EnUS);
        assert_eq!(groups[0].0, "social");
        assert_eq!(
            groups[1]
                .1
                .iter()
                .map(|entry| entry.row.title.as_str())
                .collect::<Vec<_>>(),
            ["Apple", "Delta", "Zulu"]
        );
    }

    #[tokio::test]
    async fn category_changes_survive_reopen_without_staging_rules_or_replacing_the_exit() {
        use crate::test_support::TestDir;
        let dir = TestDir::new("routing-group-edits-");
        let owner = AppRuntime::new(dir.to_path_buf()).unwrap();
        let before = owner.config().load_full().unwrap();
        let (rename, assign) = tokio::join!(
            save_category(&owner, Lang::EnUS, CategoryAction::Rename, "ai", "Research"),
            save_category(&owner, Lang::EnUS, CategoryAction::Assign, "github", "ai")
        );
        rename.unwrap();
        assign.unwrap();
        let revision = owner.config().saved_revision();
        let duplicate =
            save_category(&owner, Lang::EnUS, CategoryAction::Add, "", "research").await;
        assert_eq!(duplicate, Err("duplicate"));
        assert_eq!(owner.config().saved_revision(), revision);
        assert!(!owner.config().has_staged_pending());
        drop(owner);
        let reopened = AppRuntime::new(dir.to_path_buf()).unwrap();
        let after = reopened.config().load_full().unwrap();
        let preferences = Categories::read(&after);
        assert_eq!(preferences.label(Lang::EnUS, "ai"), "Research");
        assert_eq!(preferences.category("github", "tools"), "ai");
        for key in [
            "appRules",
            "customAppPresets",
            "servers",
            "selectedServerId",
        ] {
            assert_eq!(after[key], before[key], "{key}");
        }
    }

    #[test]
    fn application_policy_summary_counts_disabled_rules_as_follow_global() {
        let cases = [
            (json!({"action":"direct","enabled":false}), "direct", 0),
            (json!({"action":"proxy","enabled":true}), "proxy", 0),
            (
                json!({"action":"proxy","enabled":true,"targetServerId":"node"}),
                "node:node",
                1,
            ),
            (
                json!({"action":"proxy","enabled":true,"targetAutoSelect":{"scope":"subscription","subscriptionId":"feed"}}),
                "auto:subscription:feed",
                1,
            ),
            (json!({"action":"direct","enabled":true}), "direct", 2),
            (json!({"action":"block","enabled":true}), "block", 3),
        ];
        assert_eq!(summary_bucket(None, "proxy"), 0);
        for (rule, expected_id, bucket) in cases {
            let id = policy_id(Some(&rule));
            assert_eq!(id, expected_id);
            assert_eq!(summary_bucket(Some(&rule), &id), bucket);
        }
    }

    #[test]
    fn imported_presets_use_only_the_platforms_supported_identity_or_resource() {
        let mut preset = CustomAppPreset {
            id: "custom-dev".into(),
            name: "Dev".into(),
            emoji: String::new(),
            icon_url: None,
            geosite_tags: vec![],
            geoip_tags: vec![],
            process_names: Some(vec!["editor".into()]),
            package_names: vec![],
            category: Some("tools".into()),
        };
        assert!(has_local_match(Platform::Linux, &preset));
        assert!(!has_local_match(Platform::Ios, &preset));
        assert!(!has_local_match(Platform::Android, &preset));
        preset.process_names = None;
        preset.package_names.push("test.example.editor".into());
        assert!(has_local_match(Platform::Android, &preset));
        assert!(!has_local_match(Platform::Ios, &preset));
        assert!(!has_local_match(Platform::Linux, &preset));
        preset.geosite_tags.push("editor".into());
        assert!(has_local_match(Platform::Ios, &preset));
    }
}
