//! The recovery path can read the saved document even while its ordinary
//! application projection is blocked. Every write still belongs to ConfigManager.
use super::{form, schema::label, Key, Owner};
use crate::{
    commands::{
        config::{project_unlocked_ui_view, with_log_view_privacy},
        server,
    },
    i18n::Lang,
    logging::ui_lease::LogPrivacyStamp,
    runtime::config::{
        IdentityConflictRecord, IdentityConflicts, IdentityRepairChoice, IdentityRepairRequest,
    },
    slint_host::view::runtime,
    ui_read::UiReadDispatch,
};
use polaris_slint_desktop_surface::{Dashboard, MeshField, MeshFieldKind};
use tokio::{runtime::Handle, sync::oneshot};

pub(super) const STALE: Key = "identityRepair.stale";
pub(super) const LOAD_FAILED: Key = "identityRepair.loadFailed";
pub(super) const FAILED: Key = "identityRepair.failed";

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryStatus {
    Clear,
    Review,
    Retry,
}

#[derive(Default)]
pub(super) struct IdentityEntry {
    checked: Option<u64>,
    status: Option<EntryStatus>,
    pending: Option<oneshot::Receiver<(u64, EntryStatus)>>,
}

impl IdentityEntry {
    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &Owner, executor: &Handle, lang: Lang) {
        let revision = runtime(owner).config().saved_revision();
        if let Some(pending) = self.pending.as_mut() {
            match pending.try_recv() {
                Ok((checked, status)) => {
                    if checked == revision {
                        self.status = Some(status);
                        self.checked = Some(checked);
                    }
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.status = Some(EntryStatus::Retry);
                    self.checked = Some(revision);
                    self.pending = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }
        if self.checked != Some(revision) && self.pending.is_none() {
            let (tx, rx) = oneshot::channel();
            self.pending = Some(rx);
            let owner = owner.clone();
            executor.spawn_blocking(move || {
                let status = match read_preview(&owner) {
                    Ok(preview) if preview.groups.is_empty() => EntryStatus::Clear,
                    Ok(_) => EntryStatus::Review,
                    Err(_) => EntryStatus::Retry,
                };
                let _ = tx.send((revision, status));
            });
        }
        let (text, action) = match self.status {
            Some(EntryStatus::Review) => ("identityRepair.ambiguous", "identityRepair.review"),
            Some(EntryStatus::Retry) => ("identityRepair.loadFailed", "identityRepair.reload"),
            _ => ("", ""),
        };
        ui.set_node_recovery_text(label(lang, text).into());
        ui.set_node_recovery_label(label(lang, action).into());
        ui.set_node_identity_conflicted(self.status == Some(EntryStatus::Review));
    }

    pub(super) fn openable(&self) -> bool {
        matches!(self.status, Some(EntryStatus::Review | EntryStatus::Retry))
    }
}

#[derive(Default)]
pub(super) struct IdentityForm {
    pub(super) preview: Option<IdentityConflicts>,
    pub(super) revision: Option<u64>,
    pub(super) saved: Option<IdentitySaved>,
    keepers: Vec<Option<usize>>,
    acknowledged: bool,
}

#[derive(Clone, Copy)]
pub(super) struct IdentitySaved {
    requires_apply: bool,
    pub(super) readback: bool,
}

impl IdentitySaved {
    pub(super) fn message(self) -> Key {
        match (self.readback, self.requires_apply) {
            (false, _) => "identityRepair.savedRefreshFailed",
            (true, true) => "identityRepair.savedPending",
            (true, false) => "identityRepair.saved",
        }
    }
}

impl IdentityForm {
    pub(super) fn accept(&mut self, revision: u64, preview: IdentityConflicts) {
        self.keepers = vec![None; preview.groups.len()];
        self.preview = Some(preview);
        self.revision = Some(revision);
        self.acknowledged = false;
    }

    pub(super) fn invalidate(&mut self) {
        self.preview = None;
        self.revision = None;
        self.keepers.clear();
        self.acknowledged = false;
    }

    pub(super) fn change(&mut self, key: &str, value: &str) -> bool {
        let Some(preview) = self.preview.as_ref() else {
            return false;
        };
        if key == "identity-confirm" {
            if !matches!(value, "true" | "false") {
                return false;
            }
            self.acknowledged = value == "true" && self.choices().is_some();
            return true;
        }
        let Some(group) = key
            .strip_prefix("identity-keeper:")
            .and_then(|key| key.parse::<usize>().ok())
        else {
            return false;
        };
        let Some(index) = value.parse::<usize>().ok() else {
            return false;
        };
        let Some(proof) = preview.groups.get(group) else {
            return false;
        };
        if !proof.repairable || !proof.indices.contains(&index) {
            return false;
        }
        self.keepers[group] = Some(index);
        self.acknowledged = false;
        true
    }

    fn choices(&self) -> Option<Vec<IdentityRepairChoice>> {
        let groups = &self.preview.as_ref()?.groups;
        if groups.is_empty() || groups.len() != self.keepers.len() {
            return None;
        }
        groups
            .iter()
            .zip(&self.keepers)
            .map(|(group, keeper)| {
                let keeper_index = (*keeper)?;
                (group.repairable && group.indices.contains(&keeper_index)).then(|| {
                    IdentityRepairChoice {
                        indices: group.indices.clone(),
                        keeper_index,
                    }
                })
            })
            .collect()
    }

    pub(super) fn acknowledges(&self) -> bool {
        self.acknowledged
    }

    pub(super) fn can_acknowledge(&self) -> bool {
        self.choices().is_some()
    }

    pub(super) fn request(&self) -> Option<IdentityRepairRequest> {
        if !self.acknowledged || self.saved.is_some() {
            return None;
        }
        Some(IdentityRepairRequest {
            version: self.preview.as_ref()?.version.clone(),
            choices: self.choices()?,
        })
    }

    pub(super) fn render_fields(&self, lang: Lang) -> Vec<MeshField> {
        let Some(preview) = &self.preview else {
            return Vec::new();
        };
        let mut fields = Vec::new();
        for (group_index, group) in preview.groups.iter().enumerate() {
            let title = label(lang, "identityRepair.group")
                .replace("{{count}}", &(group_index + 1).to_string());
            let records = group
                .records
                .iter()
                .map(|record| (record.index.to_string(), record_label(lang, record)))
                .collect::<Vec<_>>();
            if group.repairable {
                let selected = self.keepers[group_index].map(|index| index.to_string());
                let note = records
                    .iter()
                    .map(|(_, name)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(
                        "
",
                    );
                let mut choice = form::choice(
                    &format!("identity-keeper:{group_index}"),
                    &title,
                    selected.as_deref().unwrap_or_default(),
                    records,
                );
                choice.hint = note.into();
                fields.push(choice);
            } else {
                fields.push(MeshField {
                    kind: MeshFieldKind::Note,
                    label: title.into(),
                    hint: label(lang, "identityRepair.unsupported").into(),
                    ..Default::default()
                });
                fields.extend(records.into_iter().map(|(_, record)| MeshField {
                    kind: MeshFieldKind::Note,
                    label: record.into(),
                    ..Default::default()
                }));
            }
        }
        fields
    }
}

fn record_label(lang: Lang, record: &IdentityConflictRecord) -> String {
    let record_label =
        label(lang, "identityRepair.record").replace("{{index}}", &(record.index + 1).to_string());
    let mut caption = format!("{record_label} {} · {}", record.name, record.protocol);
    if let Some(address) = &record.address {
        caption.push_str(" · ");
        match record.port {
            Some(port) if address.contains(':') && !address.starts_with('[') => {
                caption.push_str(&format!("[{address}]:{port}"));
            }
            Some(port) => caption.push_str(&format!("{address}:{port}")),
            None => caption.push_str(address),
        }
    }
    caption
}

pub(super) fn read_preview(owner: &Owner) -> Result<IdentityConflicts, Key> {
    let state = runtime(owner);
    project_unlocked_ui_view(|| state.config().identity_conflicts().map(Some))
        .ok()
        .flatten()
        .ok_or(LOAD_FAILED)
}

pub(super) fn save(
    owner: &Owner,
    request: &IdentityRepairRequest,
    privacy: LogPrivacyStamp,
) -> Result<IdentitySaved, Key> {
    let state = runtime(owner);
    if !super::unlocked() || with_log_view_privacy(|stamp| stamp) != Some(privacy) {
        return Err(FAILED);
    }
    let saved =
        server::repair_server_identities_for_runtime(&state, request).map_err(
            |error| match error {
                polaris_store::StoreError::Validation(reason) => match reason.as_str() {
                    "serverIdentityRevisionChanged" => STALE,
                    "serverIdentityRepairInvalidChoice" => "identityRepair.invalidChoice",
                    _ => "identityRepair.unsupported",
                },
                _ => FAILED,
            },
        )?;
    Ok(IdentitySaved {
        requires_apply: saved.requires_apply,
        readback: read_saved(owner),
    })
}

pub(super) fn read_saved(owner: &Owner) -> bool {
    let state = runtime(owner);
    project_unlocked_ui_view(|| {
        let response = UiReadDispatch::from_owner(&state).config_snapshot();
        Ok::<_, ()>(response.success.then_some(()))
    })
    .ok()
    .flatten()
    .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::config::IdentityConflictGroup;

    fn conflicts(version: &str) -> IdentityConflicts {
        IdentityConflicts {
            version: version.into(),
            groups: [(0, 1), (2, 3)]
                .into_iter()
                .map(|(first, second)| IdentityConflictGroup {
                    indices: vec![first, second],
                    repairable: true,
                    records: [first, second]
                        .into_iter()
                        .map(|index| IdentityConflictRecord {
                            index,
                            name: format!("fixture {index}"),
                            protocol: "trojan".into(),
                            address: None,
                            port: None,
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    #[test]
    fn recovery_requires_every_keeper_and_a_new_confirmation_after_change_or_reload() {
        let mut form = IdentityForm::default();
        form.accept(8, conflicts("one"));
        assert!(form
            .render_fields(Lang::EnUS)
            .iter()
            .all(|field| field.selected == -1));
        assert!(!form.change("identity-keeper:0", "3"));
        assert!(form.change("identity-keeper:0", "1"));
        assert!(form.change("identity-confirm", "true"));
        assert!(form.request().is_none());

        assert!(form.change("identity-keeper:1", "3"));
        assert!(form.request().is_none());
        assert!(form.change("identity-confirm", "true"));
        let request = form.request().unwrap();
        assert_eq!(request.version, "one");
        assert_eq!(
            request
                .choices
                .iter()
                .map(|choice| choice.keeper_index)
                .collect::<Vec<_>>(),
            [1, 3]
        );

        assert!(form.change("identity-keeper:0", "0"));
        assert!(form.request().is_none());
        form.invalidate();
        form.accept(9, conflicts("two"));
        assert!(form.request().is_none());
        assert!(!form.can_acknowledge());
    }

    #[test]
    fn unsupported_records_and_saved_readback_failure_never_enable_another_save() {
        let mut form = IdentityForm::default();
        let mut value = conflicts("one");
        value.groups[1].repairable = false;
        form.accept(3, value);
        assert!(!form.change("identity-keeper:1", "3"));
        assert!(form.request().is_none());
        let saved = IdentitySaved {
            readback: false,
            requires_apply: true,
        };
        form.saved = Some(saved);
        assert_eq!(saved.message(), "identityRepair.savedRefreshFailed");
        assert!(form.request().is_none());
        assert_eq!(
            IdentitySaved {
                readback: true,
                ..saved
            }
            .message(),
            "identityRepair.savedPending"
        );
    }
}
