use super::{FieldValue, StagedSettingsError, StagedSettingsField};
use crate::runtime::config::PreparedConfigEdit;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StagedRoutingScope {
    TrafficRules,
    DnsRules,
    DnsServers,
    DnsServerGroups,
    Application,
    ResourceRemoval { force: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Collection {
    name: &'static str,
    key: &'static str,
}

const TRAFFIC: Collection = Collection {
    name: "trafficRules",
    key: "id",
};
const DNS: Collection = Collection {
    name: "dnsRules",
    key: "id",
};
const APP_RULE: Collection = Collection {
    name: "appRules",
    key: "appId",
};
const APP_PRESET: Collection = Collection {
    name: "customAppPresets",
    key: "id",
};
const RESOURCE: Collection = Collection {
    name: "ruleResources",
    key: "id",
};

impl StagedRoutingScope {
    fn collections(self) -> &'static [Collection] {
        match self {
            Self::TrafficRules => &[TRAFFIC],
            Self::DnsRules => &[DNS],
            Self::DnsServers | Self::DnsServerGroups => &[],
            Self::Application => &[APP_RULE, APP_PRESET],
            Self::ResourceRemoval { .. } => &[RESOURCE],
        }
    }

    fn field(self) -> Option<&'static str> {
        match self {
            Self::Application => Some("appRoutingEnabled"),
            Self::DnsServers => Some("dnsServers"),
            Self::DnsServerGroups => Some("dnsServerGroups"),
            _ => None,
        }
    }

    fn order(self) -> Option<&'static str> {
        match self {
            Self::TrafficRules => Some("routeRuleOrder"),
            Self::DnsRules => Some("dnsRuleOrder"),
            _ => None,
        }
    }
}

impl Collection {
    fn rows(self, config: &Value) -> Result<&[Value], StagedSettingsError> {
        match config.get(self.name) {
            Some(Value::Array(rows)) => Ok(rows),
            None => Ok(&[]),
            _ => Err(StagedSettingsError::Unsupported),
        }
    }

    fn id(self, row: &Value) -> Option<&str> {
        row.get(self.key)?.as_str().filter(|id| !id.is_empty())
    }

    fn index(self, config: &Value) -> Result<BTreeMap<&str, &Value>, StagedSettingsError> {
        let rows = self.rows(config)?;
        let mut indexed = BTreeMap::new();
        for row in rows {
            let id = self.id(row).ok_or(StagedSettingsError::Unsupported)?;
            if indexed.insert(id, row).is_some() {
                return Err(StagedSettingsError::Conflict);
            }
        }
        Ok(indexed)
    }

    fn row<'a>(self, config: &'a Value, id: &str) -> Option<&'a Value> {
        self.rows(config)
            .ok()?
            .iter()
            .find(|row| self.id(row) == Some(id))
    }
}

#[derive(Clone, PartialEq)]
struct RowChange {
    collection: Collection,
    id: String,
    previous: Option<Value>,
    next: Option<Value>,
}

#[derive(Clone, PartialEq)]
struct Ordered {
    key: &'static str,
    placement: Option<OrderPlacement>,
}

#[derive(Clone, PartialEq)]
enum OrderPlacement {
    Fixed {
        previous: Vec<String>,
        next: Vec<String>,
    },
    DefaultFirst(String),
    BeforePending {
        id: String,
        following: Vec<String>,
    },
}

#[derive(Clone, PartialEq)]
pub(super) struct RoutingEdit {
    scope: StagedRoutingScope,
    rows: Vec<RowChange>,
    order: Option<Ordered>,
    field: Option<(&'static str, FieldValue, FieldValue)>,
}

fn order_for(
    config: &Value,
    collection: Collection,
    key: &str,
) -> Result<Vec<String>, StagedSettingsError> {
    let rows = collection.rows(config)?;
    let members: Vec<&str> = rows.iter().filter_map(|row| collection.id(row)).collect();
    let members_by_id: BTreeSet<_> = members.iter().copied().collect();
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    for id in config[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(members.iter().copied())
    {
        if members_by_id.contains(id) && seen.insert(id) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

impl RoutingEdit {
    pub(super) fn from_prepared(
        scope: StagedRoutingScope,
        edit: &PreparedConfigEdit,
        default_first: bool,
    ) -> Result<Option<Self>, StagedSettingsError> {
        let mut rows = Vec::new();
        for &collection in scope.collections() {
            let previous = collection.index(&edit.previous)?;
            let candidate = collection.index(&edit.candidate)?;
            for row in collection.rows(&edit.previous)? {
                let id = collection.id(row).ok_or(StagedSettingsError::Unsupported)?;
                let next = candidate.get(id).copied();
                if next != Some(row) {
                    rows.push(RowChange {
                        collection,
                        id: id.into(),
                        previous: Some(row.clone()),
                        next: next.cloned(),
                    });
                }
            }
            for row in collection.rows(&edit.candidate)? {
                let id = collection.id(row).ok_or(StagedSettingsError::Unsupported)?;
                if !previous.contains_key(id) {
                    rows.push(RowChange {
                        collection,
                        id: id.into(),
                        previous: None,
                        next: Some(row.clone()),
                    });
                }
            }
        }
        if matches!(scope, StagedRoutingScope::ResourceRemoval { .. })
            && (rows.len() != 1 || rows[0].next.is_some())
        {
            return Err(StagedSettingsError::Unsupported);
        }
        let field = scope
            .field()
            .map(|path| {
                (
                    path,
                    FieldValue::read(&edit.previous, path),
                    FieldValue::read(&edit.candidate, path),
                )
            })
            .filter(|(_, previous, next)| previous != next);
        if field.as_ref().is_some_and(|(path, _, next)| {
            if *path == "appRoutingEnabled" {
                !matches!(next, FieldValue::Present(Value::Bool(_)))
            } else {
                !matches!(next, FieldValue::Present(Value::Array(_)))
            }
        }) {
            return Err(StagedSettingsError::Unsupported);
        }
        let mut draft = Self {
            scope,
            rows,
            order: None,
            field,
        };
        let mut projected = edit.previous.clone();
        draft.overlay(&mut projected)?;
        if let Some(key) = scope
            .order()
            .filter(|key| edit.candidate.get(*key).is_some())
        {
            if !draft.rows.is_empty() || edit.candidate.get(key) != edit.previous.get(key) {
                let collection = scope.collections()[0];
                let previous = order_for(&edit.previous, collection, key)?;
                let after = order_for(&edit.candidate, collection, key)?;
                let placement = if default_first {
                    let [row] = draft.rows.as_slice() else {
                        return Err(StagedSettingsError::Unsupported);
                    };
                    if row.previous.is_some()
                        || row.next.is_none()
                        || after.first() != Some(&row.id)
                        || after[1..] != previous
                    {
                        return Err(StagedSettingsError::Unsupported);
                    }
                    Some(OrderPlacement::DefaultFirst(row.id.clone()))
                } else {
                    let natural = order_for(&projected, collection, key)?;
                    (natural != after).then_some(OrderPlacement::Fixed {
                        previous,
                        next: after,
                    })
                };
                draft.order = Some(Ordered { key, placement });
                projected = edit.previous.clone();
                draft.overlay(&mut projected)?;
            }
        }
        if projected != edit.candidate || (default_first && draft.order.is_none()) {
            return Err(StagedSettingsError::Unsupported);
        }
        Ok((projected != edit.previous).then_some(draft))
    }

    pub(super) fn insert_before_pending(
        &mut self,
        saved: &Value,
        effective: &Value,
        anchor: &str,
    ) -> Result<(), StagedSettingsError> {
        let (Some(order), [row]) = (&mut self.order, self.rows.as_slice()) else {
            return Err(StagedSettingsError::Unsupported);
        };
        if row.previous.is_some() || row.next.is_none() || order.placement.is_some() {
            return Err(StagedSettingsError::Unsupported);
        }
        if row.collection.row(saved, anchor).is_some() {
            return Err(StagedSettingsError::Conflict);
        }
        let mut ids = order_for(effective, row.collection, order.key)?;
        let index = ids
            .iter()
            .position(|id| id == anchor)
            .ok_or(StagedSettingsError::Conflict)?;
        // A pending insertion owns this row, not the whole table. If its
        // anchor is withdrawn, keep it before the next surviving neighbour.
        order.placement = Some(OrderPlacement::BeforePending {
            id: row.id.clone(),
            following: ids.split_off(index),
        });
        Ok(())
    }

    pub(super) fn field(&self) -> StagedSettingsField {
        let path = if let Some(row) = self.rows.first() {
            format!("{}/{}", row.collection.name, row.id)
        } else if let Some(order) = &self.order {
            order.key.into()
        } else {
            self.field
                .as_ref()
                .expect("a staged edit has a changed field")
                .0
                .into()
        };
        StagedSettingsField(path)
    }

    pub(super) fn is_application(&self, id: &str) -> bool {
        self.scope == StagedRoutingScope::Application
            && self.field.is_none()
            && !self.rows.is_empty()
            && self.rows.iter().all(|row| row.id == id)
    }

    pub(super) fn collides(&self, other: &Self) -> bool {
        let rows_overlap = self.rows.iter().any(|left| {
            other
                .rows
                .iter()
                .any(|right| left.collection == right.collection && left.id == right.id)
        });
        let relative_insert = other.order.as_ref().is_some_and(|order| {
            matches!(&order.placement, Some(OrderPlacement::BeforePending { .. }))
        });
        if self.scope != other.scope || relative_insert {
            return rows_overlap;
        }
        if self.field.is_some() && other.field.is_some() {
            return true;
        }
        let has_fixed_order = |edit: &Self| {
            edit.order
                .as_ref()
                .is_some_and(|order| matches!(&order.placement, Some(OrderPlacement::Fixed { .. })))
        };
        let membership = |edit: &Self| {
            edit.rows
                .iter()
                .any(|row| row.previous.is_none() || row.next.is_none())
        };
        has_fixed_order(self) && (has_fixed_order(other) || membership(other))
            || has_fixed_order(other) && membership(self)
            || rows_overlap
    }

    pub(super) fn conflicts_with(&self, config: &Value) -> bool {
        self.rows.iter().any(|row| {
            let current = row.collection.row(config, &row.id);
            current != row.previous.as_ref() && current != row.next.as_ref()
        }) || self.field.as_ref().is_some_and(|(path, prev, next)| {
            let current = FieldValue::read(config, path);
            current != *prev && current != *next
        }) || self.order.as_ref().is_some_and(|order| {
            let Some(OrderPlacement::Fixed { previous, next }) = &order.placement else {
                return false;
            };
            order_for(config, self.scope.collections()[0], order.key)
                .is_ok_and(|current| &current != previous && &current != next)
        })
    }

    pub(super) fn revise_rule(
        &mut self,
        scope: StagedRoutingScope,
        value: &Value,
        saved: &Value,
    ) -> Result<Option<()>, StagedSettingsError> {
        if self.scope != scope
            || !matches!(
                scope,
                StagedRoutingScope::TrafficRules | StagedRoutingScope::DnsRules
            )
        {
            return Ok(None);
        }
        let collection = scope.collections()[0];
        let id = collection
            .id(value)
            .ok_or(StagedSettingsError::Unsupported)?;
        let Some(index) = self
            .rows
            .iter()
            .position(|row| row.id == id && row.next.is_some())
        else {
            return Ok(None);
        };
        if self.conflicts_with(saved) {
            return Err(StagedSettingsError::Conflict);
        }
        let previous = collection.row(saved, id);
        let row = &mut self.rows[index];
        if row.next.as_ref() == Some(value) {
            return Ok(Some(()));
        }
        if previous == Some(value) {
            self.rows.remove(index);
            if self
                .order
                .as_ref()
                .is_some_and(|order| order.placement.is_none())
                && self.rows.is_empty()
            {
                self.order = None;
            }
        } else {
            row.previous = previous.cloned();
            row.next = Some(value.clone());
        }
        Ok(Some(()))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.order.is_none() && self.field.is_none()
    }

    pub(super) fn changes_dns_resources(&self) -> bool {
        matches!(
            self.scope,
            StagedRoutingScope::DnsServers | StagedRoutingScope::DnsServerGroups
        )
    }

    pub(super) fn touched_rules(&self) -> impl Iterator<Item = &Value> {
        self.rows
            .iter()
            .filter(|row| [TRAFFIC, DNS].contains(&row.collection))
            .filter_map(|row| row.next.as_ref())
    }

    pub(super) fn removed_resources(&self) -> Option<(&str, bool)> {
        let StagedRoutingScope::ResourceRemoval { force } = self.scope else {
            return None;
        };
        Some((self.rows[0].id.as_str(), force))
    }

    pub(super) fn overlay(&self, config: &mut Value) -> Result<(), StagedSettingsError> {
        for change in &self.rows {
            let root = config
                .as_object_mut()
                .ok_or(StagedSettingsError::Unsupported)?;
            let rows = root
                .entry(change.collection.name)
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .ok_or(StagedSettingsError::Unsupported)?;
            let index = rows
                .iter()
                .position(|row| change.collection.id(row) == Some(change.id.as_str()));
            match (index, &change.next) {
                (Some(index), Some(value)) => rows[index] = value.clone(),
                (Some(index), None) => {
                    rows.remove(index);
                }
                (None, Some(value)) => rows.push(value.clone()),
                (None, None) => {}
            }
        }
        if let Some((path, _, next)) = &self.field {
            next.put(config, path)?;
        }
        if let Some(order) = &self.order {
            if let Some(OrderPlacement::Fixed { next, .. }) = &order.placement {
                config[order.key] = serde_json::json!(next);
            }
            let mut ids = order_for(config, self.scope.collections()[0], order.key)?;
            let insert = match &order.placement {
                Some(OrderPlacement::DefaultFirst(id)) => Some((id, None)),
                Some(OrderPlacement::BeforePending { id, following }) => {
                    Some((id, Some(following)))
                }
                _ => None,
            };
            if let Some((id, following)) = insert {
                let index = ids
                    .iter()
                    .position(|member| member == id)
                    .ok_or(StagedSettingsError::Conflict)?;
                let row = ids.remove(index);
                let target = following.map_or(0, |after| {
                    after
                        .iter()
                        .find_map(|next| ids.iter().position(|member| member == next))
                        .unwrap_or(ids.len())
                });
                ids.insert(target, row);
            }
            config[order.key] = serde_json::json!(ids);
        }
        if !self.rows.is_empty() {
            match self.scope {
                StagedRoutingScope::TrafficRules => super::sync_traffic_rules_projection(config),
                StagedRoutingScope::DnsRules => config["configSchemaVersion"] = 4.into(),
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn prepared(previous: Value, candidate: Value) -> PreparedConfigEdit {
        PreparedConfigEdit {
            previous,
            candidate,
            revision: 0,
            provisional_tailscale: None,
        }
    }

    #[test]
    fn positioned_rule_and_order_are_one_edit_without_overwriting_unrelated_rules() {
        let mut previous =
            json!({"trafficRules": [{"id": "a"}, {"id": "b"}], "routeRuleOrder":["a","b"]});
        super::super::sync_traffic_rules_projection(&mut previous);
        let mut desired = previous.clone();
        desired["trafficRules"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"new"}));
        desired["routeRuleOrder"] = json!(["a", "new", "b"]);
        super::super::sync_traffic_rules_projection(&mut desired);
        let draft = RoutingEdit::from_prepared(
            StagedRoutingScope::TrafficRules,
            &prepared(previous.clone(), desired),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(draft.field().path(), "trafficRules/new");
        let mut latest = previous;
        latest["trafficRules"][0]["name"] = json!("renamed elsewhere");
        assert!(!draft.conflicts_with(&latest));
        draft.overlay(&mut latest).unwrap();
        assert_eq!(latest["routeRuleOrder"], json!(["a", "new", "b"]));
        assert_eq!(latest["trafficRules"][0]["name"], "renamed elsewhere");
        assert_eq!(latest["policyRules"], latest["trafficRules"]);
    }

    #[test]
    fn revising_a_staged_rule_keeps_the_slot_order_and_other_plane() {
        for (scope, collection, other, order) in [
            (
                StagedRoutingScope::TrafficRules,
                "trafficRules",
                "dnsRules",
                "routeRuleOrder",
            ),
            (
                StagedRoutingScope::DnsRules,
                "dnsRules",
                "trafficRules",
                "dnsRuleOrder",
            ),
        ] {
            let mut saved = json!({"configSchemaVersion":4});
            saved[collection] = json!([{"id":"original", "remarks":"Saved"}]);
            saved[other] = json!([{"id":"original", "remarks":"Other plane"}]);
            saved[order] = json!(["original"]);
            super::super::sync_traffic_rules_projection(&mut saved);

            let mut desired = saved.clone();
            desired[collection]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"new", "remarks":"Draft"}));
            desired[order] = json!(["new", "original"]);
            super::super::sync_traffic_rules_projection(&mut desired);
            let mut draft =
                RoutingEdit::from_prepared(scope, &prepared(saved.clone(), desired), false)
                    .unwrap()
                    .unwrap();
            let revised = json!({"id":"new", "remarks":"Revised"});
            assert_eq!(draft.revise_rule(scope, &revised, &saved), Ok(Some(())));
            assert_eq!(draft.field().path(), format!("{collection}/new"));
            let mut effective = saved.clone();
            draft.overlay(&mut effective).unwrap();
            assert_eq!(effective[collection][1], revised);
            assert_eq!(effective[order], json!(["new", "original"]));
            assert_eq!(effective[other], saved[other]);

            let mut desired = saved.clone();
            desired[collection][0]["remarks"] = "Pending edit".into();
            super::super::sync_traffic_rules_projection(&mut desired);
            let mut draft =
                RoutingEdit::from_prepared(scope, &prepared(saved.clone(), desired), false)
                    .unwrap()
                    .unwrap();
            let mut concurrent = saved.clone();
            concurrent[collection][0]["remarks"] = "Edited elsewhere".into();
            assert_eq!(
                draft.revise_rule(scope, &saved[collection][0], &concurrent),
                Err(StagedSettingsError::Conflict)
            );
            assert_eq!(
                draft.revise_rule(scope, &saved[collection][0], &saved),
                Ok(Some(()))
            );
            assert!(draft.is_empty());
        }
    }

    #[test]
    fn default_scene_insertions_compose_with_appends_without_relaxing_anchored_order() {
        for (scope, collection, order) in [
            (
                StagedRoutingScope::TrafficRules,
                "trafficRules",
                "routeRuleOrder",
            ),
            (StagedRoutingScope::DnsRules, "dnsRules", "dnsRuleOrder"),
        ] {
            let mut saved = json!({"configSchemaVersion":4});
            saved[collection] = json!([{"id":"first"}, {"id":"second"}]);
            saved[order] = json!(["first", "second"]);
            super::super::sync_traffic_rules_projection(&mut saved);
            let insert = |id: &str, index: usize, default_first: bool| {
                let mut candidate = saved.clone();
                candidate[collection]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id":id}));
                candidate[order]
                    .as_array_mut()
                    .unwrap()
                    .insert(index, json!(id));
                super::super::sync_traffic_rules_projection(&mut candidate);
                RoutingEdit::from_prepared(
                    scope,
                    &prepared(saved.clone(), candidate),
                    default_first,
                )
                .unwrap()
                .unwrap()
            };
            let first_scene = insert("first-scene", 0, true);
            let second_scene = insert("second-scene", 0, true);
            let first_default = insert("one", 2, false);
            let second_default = insert("two", 2, false);
            let explicit_first = insert("explicit", 0, false);
            let anchored = insert("here", 1, false);
            for (i, draft) in [&first_default, &first_scene, &second_scene, &second_default]
                .iter()
                .enumerate()
            {
                for earlier in
                    [&first_default, &first_scene, &second_scene, &second_default][..i].iter()
                {
                    assert!(!earlier.collides(draft));
                    assert!(!draft.collides(earlier));
                }
                assert!(explicit_first.collides(draft));
                assert!(anchored.collides(draft));
            }
            let mut effective = saved.clone();
            for draft in [first_default, first_scene, second_scene, second_default] {
                draft.overlay(&mut effective).unwrap();
            }
            assert_eq!(
                effective[order],
                json!([
                    "second-scene",
                    "first-scene",
                    "first",
                    "second",
                    "one",
                    "two"
                ])
            );
            assert_eq!(effective[collection].as_array().unwrap().len(), 6);
        }
    }

    #[test]
    fn app_rule_and_preset_are_grouped_by_their_actual_primary_keys() {
        let previous = json!({"appRules":[{"appId":"custom-1","action":"direct"}],
                             "customAppPresets":[{"id":"custom-1","name":"Example"}]});
        let candidate = json!({"appRules":[], "customAppPresets":[]});
        let draft = RoutingEdit::from_prepared(
            StagedRoutingScope::Application,
            &prepared(previous.clone(), candidate.clone()),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(draft.field().path(), "appRules/custom-1");
        let mut effective = previous;
        draft.overlay(&mut effective).unwrap();
        assert_eq!(effective, candidate);
    }

    #[test]
    fn dns_resource_drafts_follow_the_existing_collection_scope() {
        let saved = json!({
            "dnsServers": [{"id": "dns-a"}],
            "dnsServerGroups": [{"id": "group-a"}]
        });
        let mut form = saved.clone();
        form["dnsServers"][0]["name"] = json!("New resolver");
        let server = RoutingEdit::from_prepared(
            StagedRoutingScope::DnsServers,
            &prepared(saved.clone(), form.clone()),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(server.field().path(), "dnsServers");
        assert!(server.changes_dns_resources());
        let mut external = saved.clone();
        external["dnsServers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "dns-b"}));
        assert!(server.conflicts_with(&external));
        let mut group_edit = saved.clone();
        group_edit["dnsServerGroups"][0]["name"] = json!("New group");
        let group = RoutingEdit::from_prepared(
            StagedRoutingScope::DnsServerGroups,
            &prepared(saved, group_edit),
            false,
        )
        .unwrap()
        .unwrap();
        assert!(!server.collides(&group));
        group.overlay(&mut form).unwrap();
        assert_eq!(form["dnsServers"][0]["name"], "New resolver");
        assert_eq!(form["dnsServerGroups"][0]["name"], "New group");
    }

    #[test]
    fn resource_staging_rejects_writes_and_accepts_only_one_confirmed_deletion() {
        let previous = json!({"ruleResources":[{"id":"remote","sourceUrl":"https://example.invalid/resource"}]});
        let scope = StagedRoutingScope::ResourceRemoval { force: true };
        let altered =
            json!({"ruleResources":[{"id":"remote","sourceUrl":"https://example.invalid/other"}]});
        assert!(matches!(
            RoutingEdit::from_prepared(scope, &prepared(previous.clone(), altered), false),
            Err(StagedSettingsError::Unsupported),
        ));
        let removal = RoutingEdit::from_prepared(
            scope,
            &prepared(previous, json!({"ruleResources":[]})),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(removal.removed_resources(), Some(("remote", true)));
    }
}
