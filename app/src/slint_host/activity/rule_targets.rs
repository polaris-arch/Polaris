//! Plan rule changes from an observed connection value.

use std::{collections::HashMap, sync::Arc};

use polaris_config_engine::user_config::{
    cidr::normalize_cidr,
    rule::{CombineMode, Rule, RuleType},
    rule_validate::validate_rule_value,
    rules::rule_conditions,
};
use polaris_slint_desktop_surface::{
    pages::{RoutingRuleEdit, RoutingRuleIdentity},
    PageData, PageRow, RoutingConditionDraft, RoutingRuleDraft, RoutingSection,
};
use serde_json::{json, Value};
use slint::{Model, ModelRc, VecModel};

use crate::{
    commands::{
        config::{config_version, project_unlocked_ui_view},
        rules::{configured_rules_in_order, rule_toggle_state},
    },
    i18n::Lang,
    runtime::AppRuntime,
    slint_host::words,
};

use super::{ready, ActivityRuleSeed};

pub(super) struct RulePicker {
    subject: ActivityRuleSeed,
    targets: Vec<RuleTarget>,
    saved_revision: u64,
    saved_version: String,
    staged_revision: Option<u64>,
}

#[derive(Clone)]
pub(super) struct RuleTarget {
    pub(super) id: String,
    label: String,
    search: Arc<str>,
    saved_revision: u64,
    change: ConditionChange,
}

pub(super) struct RuleMutation {
    pub(super) identity: RoutingRuleIdentity,
    pub(super) staged_revision: u64,
    pub(super) value: Value,
    pub(super) removal: bool,
}

#[derive(Clone)]
enum ConditionChange {
    Append(Option<usize>, Vec<String>),
    Remove(usize, Vec<String>),
    Edit(&'static str),
    ReadOnly(&'static str, &'static str),
}

#[derive(Clone, Copy)]
enum PickerSurface {
    Home,
    Activity,
}

impl RulePicker {
    pub(super) fn open(owner: &AppRuntime, subject: ActivityRuleSeed) -> Option<Self> {
        Self::load(owner, subject, PickerSurface::Home)
    }

    pub(super) fn open_activity(owner: &AppRuntime, subject: ActivityRuleSeed) -> Option<Self> {
        project_unlocked_ui_view(|| {
            Ok::<_, ()>(Self::load(owner, subject, PickerSurface::Activity))
        })
        .ok()
        .flatten()
    }

    fn load(owner: &AppRuntime, subject: ActivityRuleSeed, surface: PickerSurface) -> Option<Self> {
        let (saved, revision) = owner.config().published_config()?;
        let (effective, staged_revision) = match surface {
            PickerSurface::Home => (None, None),
            PickerSurface::Activity => {
                let (effective, stage) =
                    super::super::routing::effective_routing_snapshot(owner, &saved).ok()?;
                (effective, Some(stage))
            }
        };
        let saved_rules: HashMap<_, _> = if effective.is_some() {
            configured_rules_in_order(&saved, "route")?
                .into_iter()
                .map(|rule| (rule["id"].as_str(), rule))
                .collect()
        } else {
            HashMap::new()
        };
        let targets = configured_rules_in_order(effective.as_ref().unwrap_or(&saved), "route")?
            .into_iter()
            .filter_map(|current| {
                let rule = serde_json::from_value::<Rule>(current.clone()).ok()?;
                rule_toggle_state(&rule, "route")?;
                let pending = effective.is_some()
                    && saved_rules.get(&current["id"].as_str()).copied() != Some(current);
                Some((rule, pending))
            })
            .flat_map(|(rule, pending)| {
                let mut targets = plans(&rule, &subject, revision);
                if pending {
                    targets.truncate(1);
                    if let Some(target) = targets.first_mut() {
                        target.change = ConditionChange::ReadOnly("home", "stagedOnlyBadge");
                    }
                }
                targets
            })
            .filter(|target| {
                !matches!(surface, PickerSurface::Home)
                    || !matches!(target.change, ConditionChange::ReadOnly(..))
            })
            .collect();
        Some(Self {
            subject,
            targets,
            saved_revision: revision,
            saved_version: config_version(&saved),
            staged_revision,
        })
    }

    pub(super) fn refreshed(&self, owner: &AppRuntime) -> Option<Self> {
        Self::open_activity(owner, self.subject.clone())
    }

    pub(super) fn is_current(&self, owner: &AppRuntime) -> bool {
        self.saved_revision == owner.config().saved_revision()
            && self.staged_revision == owner.config().staged_settings_revision()
    }

    pub(super) fn has_subject(&self, subjects: &[ActivityRuleSeed]) -> bool {
        subjects
            .iter()
            .any(|subject| subject.kind == self.subject.kind && subject.value == self.subject.value)
    }

    fn target_prefix(&self) -> String {
        self.staged_revision.map_or_else(
            || "existing:".into(),
            |stage| format!("existing:{}:{stage}:", self.saved_revision),
        )
    }

    pub(super) fn choose(&self, id: &str) -> Option<ActivityRuleSeed> {
        let mut seed = self.subject.clone();
        if id != "new" {
            let index = id
                .strip_prefix(self.target_prefix().as_str())?
                .parse::<usize>()
                .ok()?;
            let target = self.targets.get(index)?;
            if matches!(target.change, ConditionChange::ReadOnly(..)) {
                return None;
            }
            seed.target = Some(target.clone());
        }
        Some(seed)
    }

    pub(super) fn mutation(
        &self,
        owner: &AppRuntime,
        seed: &ActivityRuleSeed,
    ) -> Result<Option<RuleMutation>, &'static str> {
        let Some(target) = &seed.target else {
            return Ok(None);
        };
        if matches!(target.change, ConditionChange::Edit(_)) {
            return Ok(None);
        }
        let staged = self.staged_revision.ok_or("RULE_CONFLICT")?;
        let (config, revision) = owner.config().published_config().ok_or("RULE_CONFLICT")?;
        if revision != self.saved_revision
            || config_version(&config) != self.saved_version
            || !self.is_current(owner)
        {
            return Err("RULE_CONFLICT");
        }
        let base = configured_rules_in_order(&config, "route")
            .and_then(|rules| {
                rules
                    .into_iter()
                    .find(|rule| rule["id"].as_str() == Some(target.id.as_str()))
            })
            .ok_or("RULE_CONFLICT")?;
        let changed = target.changed_rule(base, seed).ok_or("RULE_INVALID")?;
        let removal = matches!(target.change, ConditionChange::Remove(..));
        Ok(Some(RuleMutation {
            identity: RoutingRuleIdentity {
                section: RoutingSection::Traffic,
                id: target.id.clone(),
                saved_revision: revision,
                saved_version: self.saved_version.clone(),
            },
            staged_revision: staged,
            value: changed,
            removal,
        }))
    }

    pub(super) fn quick_edit(&self, id: &str, lang: Lang) -> Option<RoutingRuleEdit> {
        let effect = QuickEffect::from_id(id)?;
        Some(RoutingRuleEdit {
            staged_revision: self.staged_revision,
            duplicate_staged_revision: None,
            identity: RoutingRuleIdentity {
                section: RoutingSection::Traffic,
                id: String::new(),
                saved_revision: self.saved_revision,
                saved_version: self.saved_version.clone(),
            },
            name: words(lang, "home", "ruleRemarks")
                .replace("{{action}}", effect.label(lang))
                .replace("{{value}}", &self.subject.value),
            conditions: vec![(
                self.subject.kind.as_id().to_owned(),
                self.subject.value.clone(),
            )],
            effect: effect.id().to_owned(),
            match_all: false,
            dns_fallback: None,
            dns_records: Default::default(),
            profile: String::new(),
            placement: String::new(),
        })
    }

    pub(super) fn search_available(&self, mobile: bool) -> bool {
        !self.targets.is_empty() && (!mobile || self.targets.len() >= 8)
    }

    pub(super) fn page(&self, lang: Lang, query: &str) -> PageData {
        self.render_page(lang, false, query)
    }

    pub(super) fn home_page(&self, lang: Lang) -> PageData {
        self.render_page(lang, true, "")
    }

    fn render_page(&self, lang: Lang, include_quick: bool, query: &str) -> PageData {
        let new = PageRow {
            id: "new".into(),
            title: self.subject.value.as_str().into(),
            action: words(lang, "rules", "addNew").into(),
            ..Default::default()
        };
        let prefix = self.target_prefix();
        let mut existing = self
            .targets
            .iter()
            .enumerate()
            .filter(|(_, target)| query.is_empty() || target.search.contains(query))
            .map(|(index, target)| {
                let (action, note) = match &target.change {
                    ConditionChange::Append(..) => (
                        if self.staged_revision.is_some() {
                            "add"
                        } else {
                            "addExisting"
                        },
                        "",
                    ),
                    ConditionChange::Remove(_, _) => ("removeValueAction", ""),
                    ConditionChange::Edit(reason) => ("editTitle", words(lang, "rules", reason)),
                    ConditionChange::ReadOnly(section, key) => ("", words(lang, section, key)),
                };
                PageRow {
                    id: format!("{prefix}{index}").into(),
                    title: target.label.as_str().into(),
                    detail: note.into(),
                    action: if action.is_empty() {
                        ""
                    } else {
                        words(lang, "rules", action)
                    }
                    .into(),
                    ..Default::default()
                }
            })
            .peekable();
        let no_match = !query.is_empty() && existing.peek().is_none();
        let quick = [QuickEffect::Proxy, QuickEffect::Direct]
            .into_iter()
            .filter(|_| include_quick)
            .map(|effect| PageRow {
                id: format!("quick:{}", effect.id()).into(),
                title: self.subject.value.as_str().into(),
                action: effect.label(lang).into(),
                ..Default::default()
            });
        let mut page = ready("", std::iter::once(new).chain(quick).chain(existing));
        if no_match {
            page.summary = words(lang, "rules", "pickNoMatch").into();
        }
        page
    }
}

#[derive(Clone, Copy)]
enum QuickEffect {
    Proxy,
    Direct,
}

impl QuickEffect {
    fn from_id(id: &str) -> Option<Self> {
        match id {
            "quick:proxy" => Some(Self::Proxy),
            "quick:direct" => Some(Self::Direct),
            _ => None,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Proxy => "proxy",
            Self::Direct => "direct",
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        words(
            lang,
            "home",
            match self {
                Self::Proxy => "ruleProxy",
                Self::Direct => "ruleDirect",
            },
        )
    }
}

impl RuleTarget {
    fn changed_rule(&self, base: &Value, subject: &ActivityRuleSeed) -> Option<Value> {
        let mut next = base.clone();
        match &self.change {
            ConditionChange::Append(None, values) => {
                let mut conditions = base["conditions"]
                    .as_array()
                    .filter(|conditions| !conditions.is_empty())
                    .cloned()
                    .unwrap_or_else(|| {
                        vec![json!({"type": base["type"], "values": base["values"]})]
                    });
                conditions.push(json!({"type": subject.kind.as_id(), "values": values}));
                next["conditions"] = conditions.into();
            }
            ConditionChange::Append(Some(index), values)
            | ConditionChange::Remove(index, values) => {
                if let Some(conditions) = next
                    .get_mut("conditions")
                    .and_then(Value::as_array_mut)
                    .filter(|rows| !rows.is_empty())
                {
                    conditions.get_mut(*index)?["values"] = json!(values);
                } else if *index == 0 {
                    next["values"] = json!(values);
                } else {
                    return None;
                }
            }
            _ => return None,
        }
        if let Some(first) = next["conditions"].as_array().and_then(|rows| rows.first()) {
            let kind = first["type"].clone();
            let values = first["values"].clone();
            next["type"] = kind;
            next["values"] = values;
        }
        Some(next)
    }

    pub(super) fn apply(
        &self,
        draft: &mut RoutingRuleDraft,
        subject: &ActivityRuleSeed,
    ) -> Option<()> {
        if draft.id.as_str() != self.id
            || draft.saved_revision.as_str().parse::<u64>().ok()? != self.saved_revision
        {
            return None;
        }
        let mut conditions: Vec<_> = draft.conditions.iter().collect();
        match &self.change {
            ConditionChange::Append(None, values) => {
                let kind = draft
                    .condition_types
                    .ids
                    .iter()
                    .position(|kind| kind == subject.kind.as_id())?;
                conditions.push(RoutingConditionDraft {
                    kind: kind as i32,
                    values: values.join("\n").into(),
                    ..Default::default()
                });
            }
            ConditionChange::Append(Some(index), values)
            | ConditionChange::Remove(index, values) => {
                conditions.get_mut(*index)?.values = values.join("\n").into();
            }
            ConditionChange::Edit(_) => return Some(()),
            ConditionChange::ReadOnly(..) => return None,
        }
        draft.conditions = ModelRc::new(VecModel::from(conditions));
        draft.can_move_up = false;
        draft.can_move_down = false;
        Some(())
    }
}

fn plans(rule: &Rule, subject: &ActivityRuleSeed, saved_revision: u64) -> Vec<RuleTarget> {
    let conditions = rule_conditions(rule);
    let name = rule
        .remarks
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| rule.type_field.as_id());
    let search: Arc<str> = std::iter::once(name)
        .chain(conditions.iter().flat_map(|condition| {
            std::iter::once(condition.type_field.as_id())
                .chain(condition.values.iter().map(String::as_str))
        }))
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase()
        .into();
    let make = |change, index: Option<usize>| RuleTarget {
        id: rule.id.clone(),
        label: index.filter(|_| conditions.len() > 1).map_or_else(
            || name.to_owned(),
            |index| format!("{name} · {}", index + 1),
        ),
        search: Arc::clone(&search),
        saved_revision,
        change,
    };
    let compatible: Vec<_> = conditions
        .iter()
        .enumerate()
        .filter(|(_, condition)| {
            compatible(subject.kind, condition.type_field)
                && validate_rule_value(condition.type_field.as_id(), &subject.value)
        })
        .collect();
    let mut options = Vec::new();
    if compatible.is_empty() {
        let change = if rule.combine_mode == Some(CombineMode::And) {
            ConditionChange::ReadOnly("rules", "pickWhyAnd")
        } else {
            ConditionChange::Append(None, vec![subject.value.clone()])
        };
        options.push(make(change, None));
    } else {
        options.extend(compatible.into_iter().map(|(index, condition)| {
            let change = if condition
                .values
                .iter()
                .any(|value| equivalent(condition.type_field, &subject.value, value))
            {
                ConditionChange::ReadOnly("rules", "appendedBadge")
            } else {
                let mut values = condition.values.clone();
                values.push(subject.value.clone());
                ConditionChange::Append(Some(index), values)
            };
            make(change, Some(index))
        }));
    }
    if !conditions
        .first()
        .is_some_and(|first| first.type_field == rule.type_field && first.values == rule.values)
        || !can_remove(subject)
    {
        return options;
    }
    let removals: Vec<_> = conditions
        .iter()
        .enumerate()
        .filter(|(_, condition)| condition.type_field == subject.kind)
        .filter_map(|(index, condition)| {
            let kept: Vec<_> = condition
                .values
                .iter()
                .filter(|value| !equivalent(subject.kind, &subject.value, value))
                .cloned()
                .collect();
            (kept.len() < condition.values.len()).then_some((index, kept))
        })
        .collect();
    match removals.len() {
        0 => {}
        1 => {
            let (index, values) = removals.into_iter().next().expect("one affected condition");
            let change = if values
                .iter()
                .any(|v| validate_rule_value(subject.kind.as_id(), v))
            {
                ConditionChange::Remove(index, values)
            } else {
                ConditionChange::Edit("removeLastValue")
            };
            options.push(make(change, Some(index)));
        }
        _ => options.push(make(ConditionChange::Edit("removeMultipleMatches"), None)),
    }
    options
}

fn compatible(subject: RuleType, condition: RuleType) -> bool {
    subject == condition
        || (subject == RuleType::Domain
            && matches!(condition, RuleType::DomainSuffix | RuleType::DomainKeyword))
}

fn equivalent(kind: RuleType, subject: &str, value: &str) -> bool {
    let value = value.trim();
    match kind {
        RuleType::ProcessName => subject == value,
        RuleType::IpCidr => {
            host_cidr(subject).is_some_and(|host| host_cidr(value).as_ref() == Some(&host))
        }
        _ => subject.eq_ignore_ascii_case(value),
    }
}

fn host_cidr(raw: &str) -> Option<String> {
    normalize_cidr(raw)
        .filter(|cidr| cidr.ends_with(if cidr.contains(':') { "/128" } else { "/32" }))
}

fn can_remove(subject: &ActivityRuleSeed) -> bool {
    match subject.kind {
        RuleType::Domain => {
            !subject.value.contains('*')
                && !subject
                    .value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'.')
        }
        RuleType::IpCidr => host_cidr(&subject.value).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slint_host::activity::observed_host_rule_seed;

    #[test]
    fn connection_append_preserves_unrelated_rule_fields_and_rejects_an_old_target() {
        let source = json!({
            "id": "rule-one", "type": "domainSuffix", "values": ["initial.example"],
            "action": "proxy", "enabled": false, "remarks": "Existing rule",
            "networkProfileId": "work", "targetServerId": "node-one",
        });
        let subject = observed_host_rule_seed("next.example").unwrap();
        let rule = serde_json::from_value(source.clone()).unwrap();
        let picker = RulePicker {
            targets: plans(&rule, &subject, 10),
            subject,
            saved_revision: 10,
            saved_version: "ten".into(),
            staged_revision: Some(2),
        };
        assert!(picker.choose("existing:10:1:0").is_none());
        let selected = picker.choose("existing:10:2:0").unwrap();
        let mut expected = source.clone();
        expected["values"] = json!(["initial.example", "next.example"]);
        assert_eq!(
            selected
                .target
                .as_ref()
                .unwrap()
                .changed_rule(&source, &selected),
            Some(expected)
        );
    }

    #[test]
    fn exact_connection_removal_keeps_other_conditions_and_defers_protected_cases() {
        let mut source = json!({
            "id": "rule-ip", "type": "ipCidr", "values": ["2001:db8::1/128", "2001:db8::/64"],
            "action": "direct", "enabled": true, "combineMode": "and",
            "conditions": [
                {"type": "ipCidr", "values": ["2001:db8::1/128", "2001:db8::/64"]},
                {"type": "domain", "values": ["initial.example"]},
            ],
        });
        let subject = observed_host_rule_seed("2001:0db8::1").unwrap();
        let rule = serde_json::from_value(source.clone()).unwrap();
        let picker = RulePicker {
            targets: plans(&rule, &subject, 10),
            subject: subject.clone(),
            saved_revision: 10,
            saved_version: "ten".into(),
            staged_revision: Some(2),
        };
        let row = picker
            .page(Lang::EnUS, "")
            .rows
            .iter()
            .find(|row| row.action == "Remove")
            .unwrap();
        let remove = picker
            .choose(row.id.as_str())
            .and_then(|seed| seed.target)
            .unwrap();
        let mut expected = source.clone();
        expected["values"] = json!(["2001:db8::/64"]);
        expected["conditions"][0]["values"] = expected["values"].clone();
        assert_eq!(remove.changed_rule(&source, &subject), Some(expected));

        source["values"] = json!(["2001:db8::1/128"]);
        source["conditions"][0]["values"] = source["values"].clone();
        let rule = serde_json::from_value(source.clone()).unwrap();
        assert!(plans(&rule, &subject, 10)
            .iter()
            .any(|target| matches!(target.change, ConditionChange::Edit("removeLastValue"))));

        source["conditions"][1] =
            json!({"type": "ipCidr", "values": ["2001:db8::1", "2001:db8::2"]});
        let rule = serde_json::from_value(source).unwrap();
        assert!(plans(&rule, &subject, 10).iter().any(|target| matches!(
            target.change,
            ConditionChange::Edit("removeMultipleMatches")
        )));
    }

    #[test]
    fn rule_search_preserves_the_snapshot_target_identity() {
        let subject = observed_host_rule_seed("observed.example").unwrap();
        let rule = |id: &str, label: &str, value: &str| Rule {
            id: id.into(),
            remarks: Some(label.into()),
            values: vec![value.into()],
            ..Default::default()
        };
        let targets = [
            rule("first", "Work", "work.example"),
            rule("second", "Personal", "Family.example"),
        ]
        .iter()
        .flat_map(|rule| plans(rule, &subject, 10))
        .collect();
        let picker = RulePicker {
            targets,
            subject,
            saved_revision: 10,
            saved_version: "ten".into(),
            staged_revision: Some(2),
        };
        assert!(picker.search_available(false));
        assert!(!picker.search_available(true));
        for query in ["personal", "family.example"] {
            let page = picker.page(Lang::EnUS, query);
            assert_eq!(page.rows.row_count(), 2);
            let row = page.rows.row_data(1).unwrap();
            assert_eq!(row.id, "existing:10:2:1");
            assert_eq!(
                picker.choose(row.id.as_str()).unwrap().target.unwrap().id,
                "second"
            );
        }
        let empty = picker.page(Lang::EnUS, "missing");
        assert_eq!(empty.rows.row_count(), 1);
        assert_eq!(empty.summary, "No matching rule");
    }

    #[test]
    fn home_quick_actions_use_the_observed_subject_and_saved_version() {
        let subject = observed_host_rule_seed("host.example").unwrap();
        let rule = Rule {
            id: "route".into(),
            type_field: RuleType::Domain,
            values: vec!["existing.example".into()],
            ..Default::default()
        };
        let picker = RulePicker {
            targets: plans(&rule, &subject, 32),
            subject,
            saved_revision: 32,
            saved_version: "observed-version".into(),
            staged_revision: None,
        };
        let ids = |page: PageData| {
            page.rows
                .iter()
                .map(|row| row.id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(picker.page(Lang::EnUS, "")), ["new", "existing:0"]);
        assert_eq!(
            ids(picker.home_page(Lang::EnUS)),
            ["new", "quick:proxy", "quick:direct", "existing:0"]
        );
        for (id, effect, name) in [
            ("quick:proxy", "proxy", "Proxy host.example"),
            ("quick:direct", "direct", "Direct host.example"),
        ] {
            let edit = picker.quick_edit(id, Lang::EnUS).unwrap();
            assert_eq!(edit.effect, effect);
            assert_eq!(edit.name, name);
            assert_eq!(edit.identity.saved_revision, 32);
            assert_eq!(edit.identity.saved_version, "observed-version");
            assert_eq!(
                edit.conditions,
                [("domain".to_owned(), "host.example".to_owned())]
            );
        }
        assert!(picker.quick_edit("quick:block", Lang::EnUS).is_none());
    }
}
