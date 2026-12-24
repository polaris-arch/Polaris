//! Node drafts retain validated rows in memory. The profile journal receives only
//! server identifiers so a restart cannot mistake unavailable credentials for D.
use super::{StagedNodeAction, StagedNodeLabel, StagedSettingsError, StagedSettingsField};
use crate::runtime::config::PreparedConfigEdit;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, PartialEq)]
struct Change {
    id: String,
    previous: Option<Value>,
    next: Option<Value>,
}

#[derive(Clone, PartialEq)]
pub(super) struct NodeEdit {
    fields: Vec<Change>,
    fallback: Option<String>,
}

fn row_id(row: &Value) -> Option<&str> {
    row.get("id")?.as_str().filter(|id| !id.is_empty())
}

fn rows(config: &Value) -> Result<&[Value], StagedSettingsError> {
    config["servers"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or(StagedSettingsError::Unsupported)
}

fn inventory(rows: &[Value]) -> Result<BTreeMap<&str, &Value>, StagedSettingsError> {
    let mut by_id = BTreeMap::new();
    for row in rows {
        let id = row_id(row).ok_or(StagedSettingsError::Unsupported)?;
        if by_id.insert(id, row).is_some() {
            return Err(StagedSettingsError::Conflict);
        }
    }
    Ok(by_id)
}

fn saved_row<'a>(config: &'a Value, id: &str) -> Option<&'a Value> {
    config["servers"]
        .as_array()?
        .iter()
        .find(|row| row_id(row) == Some(id))
}

impl NodeEdit {
    pub(super) fn from_prepared(
        edit: &PreparedConfigEdit,
    ) -> Result<Vec<Self>, StagedSettingsError> {
        let before = rows(&edit.previous)?;
        let after = rows(&edit.candidate)?;
        let previous = inventory(before)?;
        let next = inventory(after)?;
        let mut changes = Vec::new();
        for row in before {
            let id = row_id(row).ok_or(StagedSettingsError::Unsupported)?;
            let replacement = next.get(id).copied();
            if replacement != Some(row) {
                changes.push(Change {
                    id: id.into(),
                    previous: Some(row.clone()),
                    next: replacement.cloned(),
                });
            }
        }
        for row in after {
            let id = row_id(row).ok_or(StagedSettingsError::Unsupported)?;
            if !previous.contains_key(id) {
                changes.push(Change {
                    id: id.into(),
                    previous: None,
                    next: Some(row.clone()),
                });
            }
        }
        let fallback = match (
            edit.previous["selectedServerId"].as_str(),
            edit.candidate["selectedServerId"].as_str(),
        ) {
            (Some(old), new) if Some(old) != new => {
                if changes
                    .iter()
                    .any(|change| change.id == old && change.next.is_none())
                {
                    Some(new.ok_or(StagedSettingsError::Unsupported)?.into())
                } else {
                    return Err(StagedSettingsError::Unsupported);
                }
            }
            (old, new) if old != new => return Err(StagedSettingsError::Unsupported),
            _ => None,
        };
        let whole = Self {
            fields: changes,
            fallback,
        };
        let mut projected = edit.previous.clone();
        whole.overlay(&mut projected)?;
        // Pins and the recent selection list are derived at final commit from
        // the then-current saved state; neither is part of a user node intent.
        for field in ["recentServerIds", "autoSelectPins"] {
            if let Some(value) = edit.candidate.get(field) {
                projected[field] = value.clone();
            } else if let Some(object) = projected.as_object_mut() {
                object.remove(field);
            }
        }
        if projected != edit.candidate {
            return Err(StagedSettingsError::Unsupported);
        }
        if whole.fields.iter().all(|field| field.previous.is_none()) {
            Ok(whole
                .fields
                .into_iter()
                .map(|field| Self {
                    fields: vec![field],
                    fallback: None,
                })
                .collect())
        } else {
            Ok(vec![whole])
        }
    }

    pub(super) fn field(&self) -> StagedSettingsField {
        StagedSettingsField(format!("servers/{}", self.fields[0].id))
    }

    pub(super) fn label(&self) -> StagedNodeLabel {
        let first = &self.fields[0];
        let action = match (&first.previous, &first.next) {
            (None, _) => StagedNodeAction::Add,
            (_, None) => StagedNodeAction::Remove,
            _ => StagedNodeAction::Edit,
        };
        let name = if self.fields.len() == 1 {
            first
                .next
                .as_ref()
                .or(first.previous.as_ref())
                .and_then(|row| {
                    let name = row["name"].as_str()?.trim();
                    let is_initialized_from_address = row["address"].as_str() == Some(name);
                    (!name.is_empty()
                        && name != first.id
                        && !is_initialized_from_address
                        && !name.contains("://")
                        && !name.chars().any(char::is_control))
                    .then(|| name.to_owned())
                })
        } else {
            None
        };
        StagedNodeLabel {
            action,
            name,
            count: self.fields.len(),
        }
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = &str> {
        self.fields.iter().map(|change| change.id.as_str())
    }

    pub(super) fn conflicts_with(&self, config: &Value) -> bool {
        self.fields.iter().any(|change| {
            let disk = saved_row(config, &change.id);
            disk != change.previous.as_ref() && disk != change.next.as_ref()
        })
    }

    pub(super) fn removes(&self, id: &str) -> bool {
        self.fields
            .iter()
            .any(|change| change.id == id && change.next.is_none())
    }

    pub(super) fn affects_dependency(&self, next: &Self, saved: &Value) -> bool {
        if self.fallback.is_some() && next.fallback.is_some() {
            return true;
        }
        next.fields.iter().any(|change| {
            if self.ids().any(|id| id == change.id.as_str()) {
                return true;
            }
            let dependency = change
                .next
                .as_ref()
                .and_then(|row| row.get("detour"))
                .and_then(Value::as_str);
            dependency.is_some_and(|id| {
                self.removes(id)
                    || saved_row(saved, id).is_none() && self.ids().any(|other| other == id)
            })
        })
    }

    pub(super) fn overlay(&self, config: &mut Value) -> Result<(), StagedSettingsError> {
        let rows = config["servers"]
            .as_array_mut()
            .ok_or(StagedSettingsError::Unsupported)?;
        for change in &self.fields {
            let index = rows
                .iter()
                .position(|row| row_id(row) == Some(change.id.as_str()));
            match (index, &change.next) {
                (Some(index), Some(row)) => rows[index] = row.clone(),
                (Some(index), None) => {
                    rows.remove(index);
                }
                (None, Some(row)) => rows.push(row.clone()),
                (None, None) => {}
            }
        }
        if let Some(fallback) = &self.fallback {
            if config["selectedServerId"]
                .as_str()
                .is_some_and(|id| self.removes(id))
            {
                config["selectedServerId"] = Value::String(fallback.clone());
            }
        }
        Ok(())
    }
}

/// Revalidate destructive edits against actual D and the final rules before
/// committing; a new detour or changed exit cannot inherit a stale approval.
pub(super) fn validate_apply(
    edits: &[&NodeEdit],
    saved: &Value,
    candidate: &Value,
    validate_delete: impl FnOnce(&Value, &HashSet<&str>, Option<&str>) -> bool,
) -> Result<(), StagedSettingsError> {
    let rows_removed: BTreeSet<_> = edits
        .iter()
        .flat_map(|edit| edit.fields.iter())
        .filter(|change| change.next.is_none() && saved_row(saved, &change.id).is_some())
        .map(|change| change.id.as_str())
        .collect();
    if rows_removed.is_empty() {
        return Ok(());
    }
    let mut review = candidate.clone();
    review["selectedServerId"] = saved["selectedServerId"].clone();
    let mut roster = rows(candidate)?.to_vec();
    for row in rows(saved)? {
        if row_id(row).is_some_and(|id| rows_removed.contains(id)) {
            roster.push(row.clone());
        }
    }
    review["servers"] = Value::Array(roster);
    let ids = rows_removed.into_iter().collect();
    if !validate_delete(&review, &ids, candidate["selectedServerId"].as_str()) {
        return Err(StagedSettingsError::Conflict);
    }
    Ok(())
}
