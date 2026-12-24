//! Resolve a draft removal against one published saved revision and the
//! staged commands' own revision. Node credentials stay with the shared owner.
use std::collections::HashSet;

use super::{saved_row, AppRuntime, Key, Selected, CHANGED};
use crate::{
    commands::{
        config::{discard_runtime_staged_settings, overlay_runtime_staged_settings},
        server::BatchDraftRemoval,
    },
    runtime::config::{StagedSettingsDiscard, StagedSettingsError},
};

pub(super) type Removal = BatchDraftRemoval;

impl BatchDraftRemoval {
    pub(super) fn discard(self, state: &AppRuntime) -> Result<usize, Key> {
        let count = self.fields.len();
        discard_runtime_staged_settings(
            state,
            self.revision,
            StagedSettingsDiscard::Fields(self.fields),
        )
        .map_err(discard_error)?;
        Ok(count)
    }
}

pub(super) fn discard_error(error: StagedSettingsError) -> Key {
    match error {
        StagedSettingsError::Conflict => CHANGED,
        StagedSettingsError::Blocked => "home.stagedOnlyHint",
        _ => "nodes.deleteFail",
    }
}

pub(super) fn partition_removal(
    state: &AppRuntime,
    expected_revision: u64,
    ids: &[String],
) -> Result<(Vec<String>, Option<Removal>), Key> {
    let (mut effective, saved_revision) = state.config().published_config().ok_or(CHANGED)?;
    if expected_revision != saved_revision {
        return Err(CHANGED);
    }
    let (saved, unsaved): (Vec<_>, Vec<_>) = ids
        .iter()
        .partition(|id| saved_row(&effective, id).is_some());
    let saved = saved.into_iter().cloned().collect();
    if unsaved.is_empty() {
        return Ok((saved, None));
    }
    let staged = overlay_runtime_staged_settings(state, &mut effective).map_err(|_| CHANGED)?;
    let fields = unsaved
        .into_iter()
        .map(|id| {
            saved_row(&effective, id).ok_or(CHANGED)?;
            let path = format!("servers/{id}");
            staged
                .fields
                .iter()
                .find(|field| field.path() == path)
                .cloned()
                .ok_or(CHANGED)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((
        saved,
        Some(Removal {
            revision: staged.revision,
            fields,
        }),
    ))
}

pub(super) fn only_node(
    state: &AppRuntime,
    expected_revision: u64,
    id: &str,
) -> Result<Selected, Key> {
    let (mut effective, saved_revision) = state.config().published_config().ok_or(CHANGED)?;
    if expected_revision != saved_revision || saved_row(&effective, id).is_some() {
        return Err(CHANGED);
    }
    let staged = overlay_runtime_staged_settings(state, &mut effective).map_err(|_| CHANGED)?;
    let path = format!("servers/{id}");
    let field = staged
        .fields
        .into_iter()
        .find(|field| field.path() == path)
        .ok_or(CHANGED)?;
    let mut node = Selected::read(&effective, id).ok_or(CHANGED)?;
    node.draft = Some(Removal {
        revision: staged.revision,
        fields: vec![field],
    });
    Ok(node)
}

pub(super) fn withdrawn_nodes(
    state: &AppRuntime,
    expected_revision: u64,
) -> Result<HashSet<String>, Key> {
    let mask = state.config().staged_node_mask();
    if mask.node_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let (mut effective, revision) = state.config().published_config().ok_or(CHANGED)?;
    if revision != expected_revision {
        return Err(CHANGED);
    }
    let mut withdrawn = mask
        .node_ids
        .into_iter()
        .filter(|id| saved_row(&effective, id).is_some())
        .collect::<HashSet<_>>();
    overlay_runtime_staged_settings(state, &mut effective).map_err(|_| CHANGED)?;
    withdrawn.retain(|id| saved_row(&effective, id).is_none());
    Ok(withdrawn)
}
