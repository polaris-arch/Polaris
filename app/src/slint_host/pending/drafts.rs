//! Project the original ConfigManager draft. No edited values or credentials
//! cross this boundary; an operation refers to the displayed revision and row.
use super::{
    actions, runtime, text, words, AppRuntime, Completion, Handle, Lang, ModelRc, Owner,
    PendingAction, PendingIntent, PendingModel, PendingOperation, PendingView, Status, VecModel,
};
use crate::commands::config::{
    discard_runtime_staged_settings, read_runtime_staged_settings, save_runtime_staged_settings,
    StagedSettingsConflict, StagedSettingsDiscard, StagedSettingsError, StagedSettingsResolution,
    StagedSettingsSave, StagedSettingsSaveReceipt, StagedSettingsSnapshot,
};
use crate::runtime::proxy::runtime_config::{RuntimeApplyResult, StagedSaveOwner};
use polaris_slint_desktop_surface::{pages::PageIntent, PendingDraftRow};

#[derive(Default)]
pub(super) struct DraftReview {
    snapshot: Option<StagedSettingsSnapshot>,
    deciding: Option<Resolution>,
    confirm_discard: bool,
}

#[derive(Clone, Copy)]
pub(super) enum AfterSave {
    Finish,
    Apply,
    Connect,
}

struct Resolution {
    conflict: StagedSettingsConflict,
    mine: Vec<Option<bool>>,
    after: AfterSave,
}

impl Resolution {
    fn decisions(&self) -> Option<StagedSettingsResolution> {
        let choices = self.mine.iter().copied().collect::<Option<Vec<_>>>()?;
        Some(StagedSettingsResolution {
            saved_revision: self.conflict.saved_revision,
            use_mine: self
                .conflict
                .fields
                .iter()
                .zip(choices)
                .filter(|(_, mine)| *mine)
                .map(|(field, _)| field.clone())
                .collect(),
        })
    }
}

impl DraftReview {
    pub(super) fn sync(&mut self, owner: &AppRuntime, covered: bool) -> bool {
        if covered {
            self.cancel();
            return self.snapshot.take().is_some();
        }
        let Some(revision) = owner.config().staged_settings_revision() else {
            return false;
        };
        if self
            .snapshot
            .as_ref()
            .is_some_and(|view| view.revision == revision)
        {
            return false;
        }
        let Ok(snapshot) = read_runtime_staged_settings(owner) else {
            return false;
        };
        self.cancel();
        self.snapshot = Some(snapshot);
        true
    }

    pub(super) fn cancel(&mut self) {
        self.deciding = None;
        self.confirm_discard = false;
    }

    pub(super) fn field_count(&self) -> usize {
        self.snapshot.as_ref().map_or(0, |view| view.fields.len())
    }

    pub(super) fn project(&self, lang: Lang, model: &mut PendingModel, allow_apply: bool) {
        let Some(view) = self.snapshot.as_ref() else {
            return;
        };
        if !view.legacy_pending && view.fields.is_empty() {
            return;
        }
        let home = |key| words(lang, "home", key);
        let count = view.fields.len().to_string();
        model.staged_title = if view.legacy_pending {
            home("stagedOnlyBadge").into()
        } else {
            home("pendingStagedTitle")
                .replace("{{count}}", &count)
                .into()
        };
        model.staged_with_saved = if view.legacy_pending {
            model.staged_title.clone()
        } else {
            home("pendingStagedAndConfig")
                .replace("{{count}}", &count)
                .into()
        };
        if !model.open {
            return;
        }
        model.heading = model.staged_title.clone();
        if self.confirm_discard {
            model.message = home(if view.legacy_pending {
                "pendingForgetUnavailable"
            } else {
                "pendingResetConfirm"
            })
            .into();
            model.can_confirm = !model.busy;
            model.cancel = words(lang, "common", "cancel").into();
            return;
        }
        if view.legacy_pending {
            model.message = home("pendingDraftUnavailable").into();
            model.can_discard = true;
            model.discard = home("pendingForgetMarker").into();
            return;
        }
        let fields = if let Some(resolution) = &self.deciding {
            model.resolving = true;
            model.heading = home("stagedConflictTitle").into();
            model.message = home("stagedConflictDesc").into();
            model.save = home("stagedConflictSave").into();
            model.can_save = resolution.mine.iter().all(Option::is_some);
            model.mine = home("stagedConflictMine").into();
            model.disk = home("stagedConflictDisk").into();
            &resolution.conflict.fields
        } else {
            model.save = home("pendingSaveBtn").into();
            model.can_save = true;
            model.can_apply = allow_apply && !model.busy;
            model.can_discard = true;
            model.discard_one = home("pendingRevertOne").into();
            model.discard = home("pendingResetBtn").into();
            &view.fields
        };
        let rows: Vec<_> = fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                use crate::runtime::config::StagedNodeAction;
                let label = self
                    .deciding
                    .as_ref()
                    .and_then(|choice| choice.conflict.node_label(field))
                    .or_else(|| view.node_label(field))
                    .map(|node| {
                        let key = match node.action {
                            StagedNodeAction::Add => "add",
                            StagedNodeAction::Edit => "edit",
                            StagedNodeAction::Remove => "delete",
                        };
                        let title = node
                            .name
                            .as_deref()
                            .unwrap_or(words(lang, "sidebar", "server"));
                        let title = if node.count > 1 {
                            format!("{title} × {}", node.count)
                        } else {
                            title.to_owned()
                        };
                        format!("{} · {title}", words(lang, "common", key))
                    })
                    .unwrap_or_else(|| super::details::field_label(lang, field.path()).to_owned());
                let choice = self.deciding.as_ref().and_then(|d| d.mine[index]);
                PendingDraftRow {
                    title: label.into(),
                    choice: match choice {
                        Some(true) => 1,
                        Some(false) => 2,
                        None => 0,
                    },
                }
            })
            .collect();
        model.draft_rows = ModelRc::new(VecModel::from(rows));
    }
}

pub(super) enum DraftResult {
    Conflict(StagedSettingsConflict, AfterSave),
    Discarded(bool),
    Saved(StagedSaveOwner, Option<Box<RuntimeApplyResult>>),
    Connection(Result<(), actions::PageActionError>),
    Failed(StagedSettingsError),
}

impl PendingView {
    pub(super) fn finish_draft(&mut self, result: DraftResult, owner: &AppRuntime) {
        self.draft.cancel();
        self.summary = None;
        match result {
            DraftResult::Conflict(conflict, after) => {
                if self
                    .draft
                    .snapshot
                    .as_ref()
                    .is_some_and(|view| view.revision == conflict.draft_revision)
                {
                    self.draft.deciding = Some(Resolution {
                        mine: vec![None; conflict.fields.len()],
                        conflict,
                        after,
                    });
                } else {
                    self.status = text("pendingHotConflict");
                }
            }
            DraftResult::Discarded(all) => {
                self.status = text(if all {
                    "pendingResetDone"
                } else {
                    "pendingRevertedOne"
                });
            }
            DraftResult::Saved(saved, receipt) => {
                // A later edit or selection can land between the worker and the UI tick.
                // Retain recovery receipts under their own transaction owners.
                match receipt {
                    Some(reply)
                        if matches!(reply.status, "hotApplied" | "rejected")
                            && !reply.durability_pending()
                            && (!saved.is_current(owner.proxy())
                                || owner.config().has_staged_pending()) =>
                    {
                        self.status = text("pendingHotConflict")
                    }
                    Some(reply) => self.accept(*reply, false),
                    None if owner.config().saved_revision() == saved.revision
                        && !owner.config().has_staged_pending() =>
                    {
                        self.status = Some(Status::Text("common", "saved"))
                    }
                    None => self.status = text("pendingHotConflict"),
                }
            }
            DraftResult::Connection(Ok(())) => {
                self.open = false;
                self.status = None;
            }
            DraftResult::Connection(Err(error)) => {
                self.status = Some(Status::ConnectionError(error.to_string()));
            }
            DraftResult::Failed(StagedSettingsError::Conflict) => {
                self.status = text("pendingHotConflict")
            }
            DraftResult::Failed(_) => self.status = text("pendingSaveFailed"),
        }
    }

    pub(super) fn draft_intent(
        &mut self,
        intent: &PendingIntent,
        owner: &Owner,
        executor: &Handle,
    ) -> bool {
        if self.choice.is_some() || self.restart.is_some() {
            return false;
        }
        let Some(snapshot) = self.draft.snapshot.as_ref() else {
            return false;
        };
        if !snapshot.legacy_pending && snapshot.fields.is_empty() {
            return false;
        }
        let action = intent.action;
        let row = usize::try_from(intent.row).ok();
        match action {
            PendingAction::KeepMine | PendingAction::KeepDisk => {
                if let Some(decision) = self
                    .draft
                    .deciding
                    .as_mut()
                    .and_then(|d| row.and_then(|index| d.mine.get_mut(index)))
                {
                    *decision = Some(action == PendingAction::KeepMine);
                }
            }
            PendingAction::DiscardDraft => self.draft.confirm_discard = true,
            PendingAction::DiscardRow | PendingAction::Confirm => {
                let discard = if action == PendingAction::DiscardRow {
                    let Some(field) = row.and_then(|index| snapshot.fields.get(index)) else {
                        return true;
                    };
                    StagedSettingsDiscard::Field(field.clone())
                } else if self.draft.confirm_discard {
                    if snapshot.legacy_pending {
                        StagedSettingsDiscard::Legacy
                    } else {
                        StagedSettingsDiscard::All
                    }
                } else {
                    return false;
                };
                let revision = snapshot.revision;
                self.queue(owner, executor, async move |owner| {
                    let result =
                        discard_runtime_staged_settings(&runtime(&owner), revision, discard);
                    Completion::Draft(match result {
                        Ok(_) => DraftResult::Discarded(action != PendingAction::DiscardRow),
                        Err(error) => DraftResult::Failed(error),
                    })
                });
            }
            PendingAction::SaveDraft | PendingAction::Apply if !snapshot.legacy_pending => {
                let after = match &self.draft.deciding {
                    Some(resolution) => resolution.after,
                    None if action == PendingAction::Apply => AfterSave::Apply,
                    None => AfterSave::Finish,
                };
                self.save_before(owner, executor, after);
            }
            _ => return false,
        }
        true
    }

    pub(super) fn save_before(&mut self, owner: &Owner, executor: &Handle, after: AfterSave) {
        if self.request.is_some() || self.restart.is_some() || self.choice.is_some() {
            return;
        }
        self.open = true;
        self.status = None;
        let Some(snapshot) = &self.draft.snapshot else {
            self.status = Some(Status::Unsaved);
            return;
        };
        if snapshot.legacy_pending {
            return;
        }
        let revision = snapshot.revision;
        let resolution = self.draft.deciding.as_ref().and_then(Resolution::decisions);
        if self.draft.deciding.is_some() && resolution.is_none() {
            return;
        }
        self.status = text("pendingSaving");
        self.queue(owner, executor, async move |owner| {
            let state = runtime(&owner);
            let mode = match after {
                AfterSave::Finish => StagedSettingsSave::SafeHot,
                AfterSave::Connect | AfterSave::Apply => StagedSettingsSave::SaveOnly,
            };
            let outcome = Box::pin(save_runtime_staged_settings(
                &state, revision, mode, resolution,
            ))
            .await;
            let result = match outcome {
                Err(e) => DraftResult::Failed(e),
                Ok(StagedSettingsSaveReceipt::Empty) => {
                    DraftResult::Failed(StagedSettingsError::Conflict)
                }
                Ok(StagedSettingsSaveReceipt::Conflict(conflict)) => {
                    DraftResult::Conflict(conflict, after)
                }
                Ok(StagedSettingsSaveReceipt::Saved {
                    saved,
                    runtime_apply,
                    cleanup_pending,
                }) => {
                    if cleanup_pending
                        || state.config().has_staged_pending()
                        || state.config().saved_revision() != saved.revision
                        || read_runtime_staged_settings(&state).is_err()
                    {
                        return Completion::Draft(DraftResult::Failed(
                            StagedSettingsError::Conflict,
                        ));
                    }
                    match after {
                        AfterSave::Finish => DraftResult::Saved(saved, runtime_apply),
                        AfterSave::Apply => {
                            return Completion::Apply(
                                Box::pin(actions::apply_pending(
                                    &state,
                                    PendingOperation::Apply(saved),
                                ))
                                .await,
                                false,
                            )
                        }
                        AfterSave::Connect => DraftResult::Connection(
                            Box::pin(actions::dispatch(&state, PageIntent::Connect))
                                .await
                                .map(|_| ()),
                        ),
                    }
                }
            };
            Completion::Draft(result)
        });
    }
}
