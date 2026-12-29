//! Batch selection follows the current visible node model. Business writes
//! continue to use the same saved revision and guarded node transaction.
use super::*;
use polaris_slint_desktop_surface::{NodeBatchCheck, NodeBatchView};
use std::collections::HashSet;

pub(super) struct Selection {
    revision: u64,
    deletable: HashSet<String>,
    selected: HashSet<String>,
}

impl Selection {
    fn read(state: &AppRuntime, revision: u64, selected: HashSet<String>) -> Result<Self, Key> {
        read_at(state, revision, |config| {
            let mut deletable = HashSet::new();
            let mut retained = HashSet::new();
            for row in config["servers"].as_array()? {
                let Some(id) = row["id"].as_str() else {
                    continue;
                };
                if selected.contains(id) {
                    retained.insert(id.to_owned());
                }
                if server::mesh_native::is_batch_node_removable(row) {
                    deletable.insert(id.to_owned());
                }
            }
            Some(Self {
                revision,
                deletable,
                selected: retained,
            })
        })
    }

    fn toggle_visible(&mut self, visible: &[String]) {
        let visible = visible
            .iter()
            .filter(|id| !id.is_empty())
            .collect::<Vec<_>>();
        if visible.iter().all(|id| self.selected.contains(id.as_str())) {
            for id in visible {
                self.selected.remove(id);
            }
        } else {
            self.selected.extend(visible.into_iter().cloned());
        }
    }

    fn ids(&self, visible: &[String]) -> Vec<String> {
        visible
            .iter()
            .filter(|id| self.selected.contains(*id))
            .cloned()
            .collect()
    }
}

pub(super) fn visible_ids(ui: &Dashboard) -> Vec<String> {
    // Retain the positions, including non-node rows, to verify each Slint
    // checkbox against the same row when an observer republishes the model.
    ui.get_node_rows()
        .iter()
        .map(|row| {
            if row.auto_choice || row.group_heading {
                String::new()
            } else {
                row.id.to_string()
            }
        })
        .collect()
}

fn staged_only_ids(ui: &Dashboard) -> HashSet<String> {
    ui.get_node_rows()
        .iter()
        .filter(|row| !row.pending_label.is_empty())
        .map(|row| row.id.to_string())
        .collect()
}

pub(in crate::slint_host) fn measurement_ids(ui: &Dashboard, selected: &[String]) -> Vec<String> {
    let candidates = ui.get_node_measurable_ids().iter().collect::<Vec<_>>();
    let candidate_ids = candidates
        .iter()
        .map(SharedString::as_str)
        .collect::<HashSet<_>>();
    selected
        .iter()
        .filter(|id| candidate_ids.contains(id.as_str()))
        .cloned()
        .collect()
}

impl NodeEditor {
    #[cfg(mobile)]
    pub(in crate::slint_host) fn clear_group_selection(&mut self) {
        if let Some(batch) = &mut self.batch {
            batch.selected.clear();
        }
    }

    pub(super) fn publish_batch(&mut self, ui: &Dashboard, state: &AppRuntime, lang: Lang) {
        if ui.get_node_identity_conflicted() {
            self.batch = None;
            ui.set_node_batch(NodeBatchView::default());
            return;
        }

        let previous = ui.get_node_batch();
        let mut next = NodeBatchView {
            open_label: words(lang, "nodes", "batch").into(),
            ..Default::default()
        };
        let revision = state.config().saved_revision();
        if self
            .batch
            .as_ref()
            .is_some_and(|batch| batch.revision != revision)
        {
            self.batch = self
                .batch
                .take()
                .and_then(|old| Selection::read(state, revision, old.selected).ok());
        }
        if let Some(batch) = self.batch.as_mut() {
            let visible = visible_ids(ui);
            let ids = batch.ids(&visible);
            next.active = true;
            next.close_label = words(lang, "nodes", "batchExit").into();
            next.all_label = words(lang, "nodes", "selectAll").into();
            next.measure_label = words(lang, "nodes", "testGroup").into();
            next.copy_label = words(lang, "nodes", "batchCopyLinks").into();
            if !ui.get_node_scope().as_str().starts_with("sub:") {
                next.delete_label = words(lang, "common", "delete").into();
            }
            next.count_label = format!(
                "{}{}{}",
                words(lang, "nodes", "selectedPrefix"),
                ids.len(),
                words(lang, "nodes", "selectedSuffix")
            )
            .into();
            next.all_visible = !ids.is_empty()
                && visible
                    .iter()
                    .all(|id| id.is_empty() || batch.selected.contains(id));
            next.can_measure =
                ui.get_node_measure_enabled() && !measurement_ids(ui, &ids).is_empty();
            next.can_copy = !ids.is_empty();
            let staged_only = staged_only_ids(ui);
            next.can_delete = ids
                .iter()
                .any(|id| batch.deletable.contains(id) || staged_only.contains(id));
            if previous.checks.row_count() == visible.len()
                && previous.checks.iter().zip(&visible).all(|(old, id)| {
                    old.id.as_str() == id && old.checked == batch.selected.contains(id)
                })
            {
                next.checks = previous.checks.clone();
            } else {
                next.checks = ModelRc::new(VecModel::from(
                    visible
                        .into_iter()
                        .map(|id| {
                            let checked = batch.selected.contains(&id);
                            NodeBatchCheck {
                                id: id.into(),
                                checked,
                            }
                        })
                        .collect::<Vec<_>>(),
                ));
            }
        }

        if next != previous {
            ui.set_node_batch(next);
        }
    }

    pub(super) fn apply_batch(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        lang: Lang,
        displayed: u64,
        action: Action,
        key: &str,
    ) -> Result<Option<PageIntent>, Key> {
        if action == Action::BatchClose {
            self.batch = None;
            return Ok(None);
        }

        let state = runtime(owner);
        if self.page.is_some() || !unlocked() || displayed != state.config().saved_revision() {
            return Err(CHANGED);
        }

        if action == Action::BatchOpen {
            self.batch = Some(Selection::read(&state, displayed, HashSet::new())?);
            return Ok(None);
        }
        let Some(batch) = self
            .batch
            .as_mut()
            .filter(|batch| batch.revision == displayed)
        else {
            return Err(CHANGED);
        };
        let visible = visible_ids(ui);
        match action {
            Action::BatchToggle if !key.is_empty() && visible.iter().any(|id| id == key) => {
                if !batch.selected.remove(key) {
                    batch.selected.insert(key.into());
                }
            }
            Action::BatchAll => batch.toggle_visible(&visible),
            Action::BatchMeasure if ui.get_node_measure_enabled() => {
                let ids = measurement_ids(ui, &batch.ids(&visible));
                if !ids.is_empty() {
                    return Ok(Some(PageIntent::MeasureSelectedNodes(ids)));
                }
            }
            Action::BatchCopy => {
                let ids = batch.ids(&visible);
                if ids.is_empty() {
                    return Ok(None);
                }
                let urls = project_unlocked_ui_view(|| {
                    server::export_saved_server_urls(&state, displayed, &ids)
                        .map(Some)
                        .map_err(|_| CHANGED)
                })?
                .ok_or(CHANGED)?;
                if urls.is_empty() {
                    return Err("nodes.copyLinkUnsupported");
                }
                if !unlocked() {
                    return Err(CHANGED);
                }
                super::super::write_clipboard(&urls.join("\n"))
                    .map_err(|_| "nodes.copyLinksFailed")?;
                let copied = urls.len();
                let skipped = ids.len() - copied;
                let label = if skipped == 0 {
                    "copyLinksOk"
                } else {
                    "copyLinksPartial"
                };
                super::super::view::action_result(
                    ui,
                    skipped == 0,
                    words(lang, "nodes", label)
                        .replace("{{count}}", &copied.to_string())
                        .replace("{{skipped}}", &skipped.to_string()),
                );
            }
            Action::BatchDelete if !ui.get_node_scope().as_str().starts_with("sub:") => {
                let staged_only = staged_only_ids(ui);
                let ids = batch
                    .ids(&visible)
                    .into_iter()
                    .filter(|id| batch.deletable.contains(id) || staged_only.contains(id))
                    .collect::<Vec<_>>();
                if !ids.is_empty() {
                    self.revision = displayed;
                    let (persisted, drafts) = staged::partition_removal(&state, displayed, &ids)?;
                    let options = fallback_options(&state, displayed, lang, &persisted)?;
                    self.page = Some(Screen::BatchRemove {
                        ids,
                        persisted,
                        drafts,
                        options,
                        fallback: String::new(),
                    });
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

pub(in crate::slint_host) fn fallback_options(
    state: &AppRuntime,
    revision: u64,
    lang: Lang,
    ids: &[String],
) -> Result<Options, Key> {
    let withdrawn = staged::withdrawn_nodes(state, revision)?;
    read_at(state, revision, |config| {
        let Some(selected) = config["selectedServerId"].as_str() else {
            return Some(Vec::new());
        };
        if !ids.iter().any(|id| id == selected) {
            return Some(Vec::new());
        }
        let mut options = vec![(
            DIRECT_SERVER_ID.to_owned(),
            words(lang, "rules", "targetDirect").to_owned(),
        )];
        options.extend(config["servers"].as_array()?.iter().filter_map(|row| {
            let id = row["id"].as_str()?;
            if ids.iter().any(|removed| removed == id)
                || withdrawn.contains(id)
                || !subscription::is_viable_fallback_exit(row)
            {
                return None;
            }
            Some((id.to_owned(), row["name"].as_str()?.to_owned()))
        }));
        Some(options)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_actions_and_select_all_only_affect_the_visible_selection() {
        let mut batch = Selection {
            revision: 15,
            deletable: Default::default(),
            selected: HashSet::from(["b".into(), "a".into()]),
        };
        let next = ["c".into(), "".into(), "a".into()];
        assert_eq!(batch.ids(&next), ["a"]);
        batch.toggle_visible(&next);
        assert_eq!(batch.ids(&next), ["c", "a"]);
        batch.toggle_visible(&next);
        assert!(batch.ids(&next).is_empty());
        assert_eq!(batch.ids(&["b".into()]), ["b"]);
    }
}
