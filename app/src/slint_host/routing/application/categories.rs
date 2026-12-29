use std::collections::{BTreeMap, BTreeSet};

use polaris_slint_desktop_surface::CategoryAction;
use serde_json::{json, Value};

use crate::i18n::Lang;

const KEY: &str = "appCategories";
const BUILTINS: [&str; 5] = ["ai", "game", "social", "tools", "video"];
const ALL: &str = "all";
const FALLBACK: &str = "tools";
const ID_PREFIX: &str = "app-category";

pub(in crate::slint_host::routing) fn is_builtin(id: &str) -> bool {
    BUILTINS.contains(&id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::slint_host::routing) struct Categories {
    order: Vec<String>,
    names: BTreeMap<String, String>,
    assignments: BTreeMap<String, String>,
    legacy: BTreeSet<String>,
}

impl Categories {
    pub(in crate::slint_host::routing) fn read(saved: &Value) -> Self {
        let stored = &saved[KEY];
        let mut seen = BTreeSet::new();
        let order = stored["order"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| is_group_id(id) && seen.insert(*id))
            .map(str::to_owned)
            .collect();
        let mut names = string_map(&stored["names"]);
        names.retain(|id, _| is_group_id(id));
        let mut assignments = string_map(&stored["assignments"]);
        assignments.retain(|id, category| !id.trim().is_empty() && is_group_id(category));
        let legacy = saved["customAppPresets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|preset| preset["category"].as_str())
            .filter(|id| is_group_id(id) && !generated_id(id))
            .map(str::to_owned)
            .collect();
        Self {
            order,
            names,
            assignments,
            legacy,
        }
    }

    pub(in crate::slint_host::routing) fn ids(&self) -> Vec<String> {
        BUILTINS
            .into_iter()
            .chain(self.legacy.iter().map(String::as_str))
            .chain(self.names.keys().map(String::as_str))
            .filter(|id| self.contains(id))
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub(in crate::slint_host::routing) fn label<'a>(&'a self, lang: Lang, id: &'a str) -> &'a str {
        self.names
            .get(id)
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| super::category_label(lang, id))
    }

    pub(in crate::slint_host::routing) fn category<'a>(
        &'a self,
        app_id: &str,
        original: &'a str,
    ) -> &'a str {
        if let Some(category) = self
            .assignments
            .get(app_id)
            .filter(|category| self.contains(category))
        {
            return category;
        }
        if !is_group_id(original)
            || (generated_id(original) && !self.contains(original))
            || (!is_builtin(original)
                && self
                    .names
                    .get(original)
                    .is_some_and(|name| name.trim().is_empty()))
        {
            return FALLBACK;
        }
        original
    }

    pub(in crate::slint_host::routing) fn order(&self) -> &[String] {
        &self.order
    }

    pub(in crate::slint_host::routing) fn contains(&self, id: &str) -> bool {
        is_builtin(id)
            || self
                .names
                .get(id)
                .map_or_else(|| self.legacy.contains(id), |name| !name.trim().is_empty())
    }

    fn checked_name<'a>(
        &self,
        lang: Lang,
        id: &str,
        value: &'a str,
    ) -> Result<&'a str, &'static str> {
        let name = value.trim();
        if name.is_empty() {
            return Err("invalidName");
        }
        let folded = name.to_lowercase();
        if super::category_label(lang, ALL).to_lowercase() == folded
            || self
                .ids()
                .iter()
                .any(|other| other != id && self.label(lang, other).to_lowercase() == folded)
        {
            return Err("duplicate");
        }
        Ok(name)
    }
}

fn is_group_id(id: &str) -> bool {
    !id.trim().is_empty() && id != ALL
}

fn generated_id(id: &str) -> bool {
    id.strip_prefix(ID_PREFIX)
        .and_then(|id| id.strip_prefix('-'))
        .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok())
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_str().map(|value| (key.clone(), value.to_owned())))
        .collect()
}

pub(in crate::slint_host::routing) fn edit(
    current: &mut Value,
    lang: Lang,
    action: CategoryAction,
    id: &str,
    value: &str,
) -> Result<(), &'static str> {
    if !current.is_object() {
        return Err("unavailable");
    }
    let before = Categories::read(current);
    let mut categories = before.clone();
    match action {
        CategoryAction::Add => {
            let name = categories.checked_name(lang, "", value)?;
            let id = super::super::entity::entity_id("", ID_PREFIX);
            categories.names.insert(id, name.to_owned());
        }
        CategoryAction::Rename if categories.contains(id) => {
            let name = categories.checked_name(lang, id, value)?;
            if name != categories.label(lang, id) {
                categories.names.insert(id.to_owned(), name.to_owned());
            }
        }
        CategoryAction::Remove if categories.contains(id) && !is_builtin(id) => {
            if categories.legacy.contains(id) {
                // Legacy presets can still name this group. An empty label records its deletion.
                categories.names.insert(id.to_owned(), String::new());
            } else {
                categories.names.remove(id);
            }
            categories.order.retain(|group| group != id);
            categories.assignments.retain(|_, group| group != id);
        }
        CategoryAction::Move if categories.contains(id) && categories.contains(value) => {
            if id != value {
                let mut order = super::sorted_ids(&categories, lang);
                let from = order
                    .iter()
                    .position(|group| group == id)
                    .ok_or("unavailable")?;
                let to = order
                    .iter()
                    .position(|group| group == value)
                    .ok_or("unavailable")?;
                let group = order.remove(from);
                order.insert(to, group);
                categories.order = order;
            }
        }
        CategoryAction::Assign if !id.trim().is_empty() && categories.contains(value) => {
            categories
                .assignments
                .insert(id.to_owned(), value.to_owned());
        }
        CategoryAction::ResetOrder => categories.order.clear(),
        _ => return Err("unavailable"),
    }
    if categories != before {
        current[KEY] = json!({
            "order": categories.order,
            "names": categories.names,
            "assignments": categories.assignments,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(
        saved: &mut Value,
        action: CategoryAction,
        id: &str,
        value: &str,
    ) -> Result<(), &'static str> {
        edit(saved, Lang::EnUS, action, id, value)
    }

    #[test]
    fn groups_include_empty_named_and_legacy_categories_and_ignore_invalid_targets() {
        let saved = json!({
            "appCategories": {
                "order": ["music", "ai", "music"],
                "names": {"ai": "Research", "music": "Music", "all": "Do not display"},
                "assignments": {"one": "music", "two": "missing"}
            },
            "customAppPresets": [{"category": "Legacy"}],
        });
        let categories = Categories::read(&saved);
        assert_eq!(
            categories.ids(),
            ["Legacy", "ai", "game", "music", "social", "tools", "video"]
        );
        assert_eq!(categories.order(), ["music", "ai"]);
        assert_eq!(categories.label(Lang::EnUS, "ai"), "Research");
        assert_eq!(categories.category("one", "tools"), "music");
        assert_eq!(categories.category("two", "Legacy"), "Legacy");
        assert_eq!(categories.label(Lang::EnUS, "Legacy"), "Legacy");
    }

    #[test]
    fn edits_keep_only_explicit_preferences_and_leave_routing_rules_alone() {
        let rules = json!([{"appId": "one", "action": "direct"}]);
        let mut saved = json!({ "appRules": rules });
        assert_eq!(
            change(&mut saved, CategoryAction::Add, "", "  "),
            Err("invalidName")
        );
        assert!(saved.get(KEY).is_none());
        change(&mut saved, CategoryAction::Add, "", "  Music  ").unwrap();
        let added = Categories::read(&saved);
        let id = added.ids().into_iter().find(|id| !is_builtin(id)).unwrap();
        assert!(generated_id(&id));
        assert_eq!(added.label(Lang::EnUS, &id), "Music");
        assert!(added.order().is_empty());
        assert_eq!(
            change(&mut saved, CategoryAction::Rename, "ai", "mUsIc"),
            Err("duplicate")
        );
        assert_eq!(
            change(&mut saved, CategoryAction::Remove, "ai", ""),
            Err("unavailable")
        );
        assert_eq!(
            change(&mut saved, CategoryAction::Assign, "one", ALL),
            Err("unavailable")
        );
        change(&mut saved, CategoryAction::Rename, "ai", "Research").unwrap();
        change(
            &mut saved,
            CategoryAction::Assign,
            "not-installed-here",
            &id,
        )
        .unwrap();

        let mut expected = super::super::sorted_ids(&Categories::read(&saved), Lang::EnUS);
        let moved = expected[0].clone();
        let target = expected[2].clone();
        expected.remove(0);
        expected.insert(2, moved.clone());
        change(&mut saved, CategoryAction::Move, &moved, &target).unwrap();
        assert_eq!(Categories::read(&saved).order(), expected.as_slice());

        change(&mut saved, CategoryAction::ResetOrder, "", "").unwrap();
        assert_eq!(saved[KEY]["order"], json!([]));
        assert_eq!(saved[KEY]["names"][id.as_str()], "Music");
        assert_eq!(saved[KEY]["names"]["ai"], "Research");
        assert_eq!(saved[KEY]["names"].as_object().unwrap().len(), 2);
        assert_eq!(saved[KEY]["assignments"], json!({"not-installed-here": id}));
        assert_eq!(saved["appRules"], rules);
    }

    #[test]
    fn deleting_groups_falls_back_without_reviving_the_original_group_ids() {
        let mut saved = json!({
            "customAppPresets": [{"id": "custom-old", "category": "Legacy"}],
            "appCategories": {
                "order": ["ai", "Legacy"],
                "names": {},
                "assignments": {"chatgpt": "Legacy", "elsewhere": "ai"}
            }
        });
        change(&mut saved, CategoryAction::Rename, "Legacy", "Old apps").unwrap();
        assert_eq!(
            Categories::read(&saved).label(Lang::EnUS, "Legacy"),
            "Old apps"
        );
        change(&mut saved, CategoryAction::Remove, "Legacy", "").unwrap();
        let reopened = Categories::read(&saved);
        assert!(!reopened.ids().iter().any(|id| id == "Legacy"));
        assert_eq!(reopened.category("chatgpt", "ai"), "ai");
        assert_eq!(reopened.category("custom-old", "Legacy"), "tools");
        assert_eq!(saved[KEY]["assignments"], json!({"elsewhere": "ai"}));
        assert_eq!(saved[KEY]["order"], json!(["ai"]));
        assert_eq!(saved["customAppPresets"][0]["category"], "Legacy");

        change(&mut saved, CategoryAction::Add, "", "New apps").unwrap();
        let fresh = Categories::read(&saved);
        let id = fresh.ids().into_iter().find(|id| generated_id(id)).unwrap();
        saved["customAppPresets"][0]["category"] = id.as_str().into();
        change(&mut saved, CategoryAction::Remove, &id, "").unwrap();
        let reopened = Categories::read(&saved);
        assert!(!reopened.ids().contains(&id));
        assert_eq!(reopened.category("custom-old", &id), "tools");
        assert!(saved[KEY]["names"].get(id.as_str()).is_none());
    }
}
