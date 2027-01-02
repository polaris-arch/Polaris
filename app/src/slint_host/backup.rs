//! The backup page retains selections and receipts from file and Android system operations.
use super::{locale_catalog, view::Owner, words};
use crate::{
    commands::misc::backup::{
        backup_apply_native, backup_export_native, backup_pick_native, BackupApplied, BackupPreview,
    },
    i18n::{self, Lang},
};
#[cfg(desktop)]
use crate::{
    commands::misc::backup::{backup_pick_dropped_native, backup_pick_previous_native},
    desktop_profile_transfer::StartupProfileNotice,
};
use polaris_slint_desktop_surface::{
    pages::BackupIntent, BackupAction, BackupChoiceRow, BackupCopy, BackupModel, Dashboard,
    SystemBackupModel,
};
use polaris_store::backup::{BackupCategory, BACKUP_CATEGORIES};
use slint::{ModelRc, VecModel};
use std::{collections::BTreeSet, future::Future, sync::mpsc};
use tokio::runtime::Handle;

#[derive(Clone, Copy)]
enum Feedback {
    Error(&'static str),
    Exported,
    Restored { unavailable: usize },
}

enum Completion {
    Pick(Result<Option<Box<BackupPreview>>, &'static str>),
    Export(Result<Option<String>, &'static str>),
    Apply(Result<BackupApplied, &'static str>),
    #[cfg(target_os = "android")]
    SystemBackup(SystemBackup),
}

impl Completion {
    fn picked(result: Result<Option<BackupPreview>, &'static str>) -> Self {
        Self::Pick(result.map(|item| item.map(Box::new)))
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Confirmation {
    #[default]
    None,
    Restore,
    DiscardPreview,
    DiscardPage,
}

#[cfg(target_os = "android")]
#[derive(Clone, Copy)]
enum SystemBackupOperation {
    Read,
    Set(bool),
}

#[cfg(target_os = "android")]
#[derive(Default)]
struct SystemBackup {
    enabled: Option<bool>,
    pending: bool,
    failed: Option<SystemBackupOperation>,
}

#[cfg(target_os = "android")]
impl SystemBackup {
    fn from_receipts(
        operation: SystemBackupOperation,
        write: Result<(), String>,
        read: Result<bool, String>,
    ) -> Self {
        if let Err(error) = &write {
            log::warn!("System backup write failed: {error}");
        }
        if let Err(error) = &read {
            log::warn!("System backup read failed: {error}");
        }
        let enabled = read.ok();
        let mismatched = matches!(
            operation,
            SystemBackupOperation::Set(expected) if enabled.is_some_and(|actual| actual != expected)
        );
        let failed = if write.is_err() || mismatched {
            Some(operation)
        } else {
            enabled.is_none().then_some(SystemBackupOperation::Read)
        };
        Self {
            enabled,
            pending: false,
            failed,
        }
    }
}

pub(crate) struct BackupView {
    sender: mpsc::Sender<(u64, Completion)>,
    replies: mpsc::Receiver<(u64, Completion)>,
    epoch: u64,
    busy: bool,
    confirmation: Confirmation,
    preview: Option<Box<BackupPreview>>,
    export: BTreeSet<BackupCategory>,
    restore: BTreeSet<BackupCategory>,
    feedback: Option<Feedback>,
    rendered_language: Option<Lang>,
    dirty: bool,
    #[cfg(target_os = "android")]
    system_backup: SystemBackup,
    #[cfg(target_os = "android")]
    reopen_after_recreation: bool,
    services: Option<super::services::Services>,
    #[cfg(desktop)]
    previous_profile: Option<StartupProfileNotice>,
}

impl Default for BackupView {
    fn default() -> Self {
        let (sender, replies) = mpsc::channel();
        Self {
            sender,
            replies,
            epoch: 0,
            busy: false,
            confirmation: Confirmation::None,
            preview: None,
            export: BACKUP_CATEGORIES.into_iter().collect(),
            restore: BTreeSet::new(),
            feedback: None,
            rendered_language: None,
            dirty: true,
            #[cfg(target_os = "android")]
            system_backup: SystemBackup::default(),
            #[cfg(target_os = "android")]
            reopen_after_recreation: false,
            services: None,
            #[cfg(desktop)]
            previous_profile: None,
        }
    }
}

impl BackupView {
    #[cfg(target_os = "android")]
    pub(super) fn take_for_android_recreation(&mut self, open: bool) -> Option<Self> {
        if !open && !self.reopen_after_recreation {
            return None;
        }
        if !self.busy
            && self.preview.is_none()
            && self.feedback.is_none()
            && !self.system_backup.pending
            && self.system_backup.failed.is_none()
        {
            return None;
        }
        let mut retained = std::mem::take(self);
        retained.reopen_after_recreation = true;
        retained.rendered_language = None;
        retained.confirmation = Confirmation::None;
        retained.dirty = true;
        Some(retained)
    }

    #[cfg(desktop)]
    pub(super) fn desktop(previous_profile: Option<StartupProfileNotice>) -> Self {
        Self {
            previous_profile,
            ..Self::default()
        }
    }

    #[cfg(desktop)]
    pub(super) fn drop_file(
        &mut self,
        ui: &Dashboard,
        executor: &Handle,
        path: &std::path::Path,
    ) -> bool {
        if self.busy
            || self.preview.is_some()
            || !ui.get_backup_settings_open()
            || ui.get_privacy_covered()
        {
            return false;
        }
        let path = path.to_owned();
        self.start(executor, async move {
            Completion::picked(backup_pick_dropped_native(path).await)
        });
        self.publish_edit(ui);
        true
    }

    pub(super) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        visible: bool,
        #[cfg(target_os = "android")] executor: &Handle,
        services: &super::services::Services,
    ) {
        if self.services.is_none() {
            self.services = Some(services.clone());
        }
        while let Ok((epoch, reply)) = self.replies.try_recv() {
            #[cfg(target_os = "android")]
            if let Completion::SystemBackup(state) = reply {
                if epoch == self.epoch {
                    self.system_backup = state;
                } else {
                    self.system_backup.pending = false;
                }
                self.dirty = true;
                continue;
            }
            self.busy = false;
            if epoch == self.epoch {
                self.receive(reply);
            }
            self.dirty = true;
        }
        if !visible {
            return;
        }
        #[cfg(target_os = "android")]
        if self.reopen_after_recreation && crate::android_ui::system_interaction_ready() {
            use polaris_slint_desktop_surface::ApplicationPage;
            // A matching picker session keeps its receiver across Activity replacement.
            // Restore its destination once, without displacing a later user selection.
            self.reopen_after_recreation = false;
            if ui.get_page() == ApplicationPage::Home
                && ui.invoke_navigate_main(ApplicationPage::Settings)
            {
                ui.invoke_show_backup(true);
            }
        }
        #[cfg(target_os = "android")]
        if ui.get_backup_settings_open()
            && self.system_backup.enabled.is_none()
            && self.system_backup.failed.is_none()
            && !self.system_backup.pending
        {
            self.request_system_backup(executor, SystemBackupOperation::Read);
        }
        let runtime = super::view::runtime(owner);
        let lang = i18n::runtime_lang(Some(&runtime));
        if self.rendered_language != Some(lang) {
            ui.set_backup_copy(copy(lang));
            self.rendered_language = Some(lang);
            self.dirty = true;
        }
        if ui.get_backup_settings_open() && self.dirty {
            // A picker can replace the Android Activity before the result arrives.
            // Consume a completed receipt once, on the restored backup page.
            let mut data = self.model(lang);
            if matches!(
                self.feedback,
                Some(Feedback::Exported | Feedback::Restored { unavailable: 0 })
            ) {
                self.feedback = None;
                ui.invoke_show_toast(std::mem::take(&mut data.feedback));
            }
            Self::publish(ui, data);
            self.dirty = false;
        }
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        intent: BackupIntent,
    ) {
        if let BackupIntent::Action(BackupAction::Leave) = intent {
            self.epoch = self.epoch.wrapping_add(1);
            if cfg!(desktop) && !self.busy && self.preview.is_some() {
                // Leaving through another top-level destination is not a discard.
                self.confirmation = Confirmation::None;
            } else {
                self.clear_preview();
            }
            self.feedback = None;
            #[cfg(target_os = "android")]
            {
                self.system_backup.enabled = None;
                self.system_backup.failed = None;
            }
            self.dirty = true;
            return;
        }
        if !ui.get_backup_settings_open() || ui.get_privacy_covered() {
            return;
        }
        #[cfg(target_os = "android")]
        if let BackupIntent::Action(BackupAction::ToggleSystemBackup) = intent {
            if let Some(enabled) = self.system_backup.enabled.filter(|_| {
                !self.busy
                    && !self.system_backup.pending
                    && self.preview.is_none()
                    && crate::android_ui::system_interaction_ready()
            }) {
                self.request_system_backup(executor, SystemBackupOperation::Set(!enabled));
                self.publish_edit(ui);
            }
            return;
        }
        if self.busy {
            return;
        }
        match intent {
            BackupIntent::Toggle(id) if self.confirmation == Confirmation::None => {
                let Some(category) = BackupCategory::from_wire(&id) else {
                    return;
                };
                if let Some(preview) = &self.preview {
                    if !restorable(preview, category) {
                        return;
                    }
                    let link_dns_resources = restorable(preview, BackupCategory::DnsResources)
                        && !preview
                            .standalone_tables
                            .contains_key(BackupCategory::DnsRules.as_str());
                    toggle(&mut self.restore, category, link_dns_resources);
                } else {
                    toggle(&mut self.export, category, true);
                }
            }
            BackupIntent::Action(BackupAction::Pick) if self.preview.is_none() => {
                let owner = owner.clone();
                #[cfg(target_os = "ios")]
                let attachment = crate::slint_ios::active_attachment();
                self.start(executor, async move {
                    Completion::picked(
                        backup_pick_native(
                            &owner,
                            #[cfg(target_os = "ios")]
                            attachment,
                        )
                        .await,
                    )
                });
            }
            #[cfg(desktop)]
            BackupIntent::Action(BackupAction::PickPrevious)
                if self.preview.is_none() && self.previous_available() =>
            {
                let owner = owner.clone();
                self.start(executor, async move {
                    Completion::picked(backup_pick_previous_native(&owner).await)
                });
            }
            BackupIntent::Action(BackupAction::ExportFile)
                if self.preview.is_none() && !self.export.is_empty() =>
            {
                let owner = owner.clone();
                let selected = self.export.iter().copied().collect();
                #[cfg(target_os = "ios")]
                let attachment = crate::slint_ios::active_attachment();
                self.start(executor, async move {
                    Completion::Export(
                        backup_export_native(
                            &owner,
                            selected,
                            #[cfg(target_os = "ios")]
                            attachment,
                        )
                        .await,
                    )
                });
            }
            BackupIntent::Action(BackupAction::ToggleAll) if self.preview.is_none() => {
                if self.export.len() == BACKUP_CATEGORIES.len() {
                    self.export.clear();
                } else {
                    self.export.extend(BACKUP_CATEGORIES);
                }
            }
            BackupIntent::Action(BackupAction::Review)
                if self.confirmation == Confirmation::None
                    && self.preview.is_some()
                    && !self.restore.is_empty() =>
            {
                self.confirmation = Confirmation::Restore;
            }
            BackupIntent::Action(BackupAction::Confirm)
                if self.confirmation == Confirmation::Restore && !self.restore.is_empty() =>
            {
                let Some(preview) = self.preview.as_deref().cloned() else {
                    return;
                };
                let owner = owner.clone();
                let selected = self.restore.iter().copied().collect();
                let services = self.services.clone();
                self.start(executor, async move {
                    let result = backup_apply_native(&owner, preview, selected).await;
                    if let (Some(services), Ok(saved)) = (services, result.as_ref()) {
                        services.on_config_changed();
                        if saved.exit_changed && owner.config().saved_revision() == saved.revision {
                            services.invalidate_unlock(owner.proxy().status().running, false);
                        }
                    }
                    Completion::Apply(result)
                });
            }
            BackupIntent::Action(BackupAction::RequestLeave)
                if cfg!(desktop)
                    && self.preview.is_some()
                    && self.confirmation == Confirmation::None =>
            {
                self.confirmation = Confirmation::DiscardPage;
            }
            BackupIntent::Action(BackupAction::ConfirmDiscard)
                if matches!(
                    self.confirmation,
                    Confirmation::DiscardPage | Confirmation::DiscardPreview
                ) =>
            {
                self.clear_preview();
                self.feedback = None;
            }
            BackupIntent::Action(BackupAction::Cancel) => {
                if self.confirmation != Confirmation::None {
                    self.confirmation = Confirmation::None;
                } else if cfg!(desktop) && self.preview.is_some() {
                    self.confirmation = Confirmation::DiscardPreview;
                } else {
                    self.clear_preview();
                    self.feedback = None;
                }
            }
            _ => return,
        }
        self.publish_edit(ui);
    }

    fn publish(ui: &Dashboard, mut data: BackupModel) {
        let current = ui.get_backup_data();
        if current.preview == data.preview {
            super::retain_rows_by(&current.choices, &mut data.choices, |a, b| a.id == b.id);
        }
        if current != data {
            ui.set_backup_data(data);
        }
    }

    fn publish_edit(&mut self, ui: &Dashboard) {
        self.dirty = true;
        if let Some(lang) = self.rendered_language {
            Self::publish(ui, self.model(lang));
            self.dirty = false;
        }
    }

    #[cfg(target_os = "android")]
    fn request_system_backup(&mut self, executor: &Handle, operation: SystemBackupOperation) {
        use crate::runtime::proxy::android_bridge;
        self.system_backup.pending = true;
        self.system_backup.failed = None;
        self.dirty = true;
        let epoch = self.epoch;
        let sender = self.sender.clone();
        executor.spawn(async move {
            let write = match operation {
                SystemBackupOperation::Read => Ok(()),
                SystemBackupOperation::Set(enabled) => {
                    android_bridge::set_system_backup(enabled).await
                }
            };
            let read = android_bridge::system_backup().await;
            let state = SystemBackup::from_receipts(operation, write, read);
            let _ = sender.send((epoch, Completion::SystemBackup(state)));
        });
    }

    fn start(
        &mut self,
        executor: &Handle,
        action: impl Future<Output = Completion> + Send + 'static,
    ) {
        self.busy = true;
        self.feedback = None;
        let epoch = self.epoch;
        let sender = self.sender.clone();
        executor.spawn(async move {
            let _ = sender.send((epoch, action.await));
        });
    }

    fn clear_preview(&mut self) {
        self.preview = None;
        self.restore.clear();
        self.confirmation = Confirmation::None;
    }

    fn receive(&mut self, reply: Completion) {
        self.feedback = match reply {
            Completion::Pick(Ok(Some(preview))) => {
                if preview.is_previous_profile() {
                    self.restore.clear();
                } else {
                    self.restore = preview
                        .available
                        .iter()
                        .copied()
                        .filter(|category| restorable(&preview, *category))
                        .collect();
                }
                self.preview = Some(preview);
                None
            }
            Completion::Pick(Ok(None)) | Completion::Export(Ok(None)) => None,
            Completion::Export(Ok(Some(_))) => Some(Feedback::Exported),
            Completion::Apply(Ok(saved)) => {
                self.clear_preview();
                Some(Feedback::Restored {
                    unavailable: saved.unavailable_interface_bindings,
                })
            }
            Completion::Apply(Err(code)) => {
                if code == "changedSincePreview" {
                    self.clear_preview();
                } else {
                    self.confirmation = Confirmation::None;
                }
                Some(Feedback::Error(code))
            }
            Completion::Pick(Err(code)) | Completion::Export(Err(code)) => {
                Some(Feedback::Error(code))
            }
            #[cfg(target_os = "android")]
            Completion::SystemBackup(..) => unreachable!("system backup has a separate receipt"),
        };
    }

    fn model(&self, lang: Lang) -> BackupModel {
        let (choices, caption, warning, scope, can_submit) = match self.preview.as_deref() {
            Some(preview) => {
                let mut absent = 0;
                let mut selected = Vec::new();
                let mut merged = Vec::new();
                let choices: Vec<_> = preview
                    .available
                    .iter()
                    .copied()
                    .map(|category| {
                        let labels = category_label(lang, category, Some(preview));
                        let checked = self.restore.contains(&category);
                        if checked {
                            selected.push(labels.clone());
                            if preview.standalone_tables.contains_key(category.as_str()) {
                                merged.push(labels.clone());
                            }
                            absent += preview
                                .unavailable_interface_bindings
                                .get(&category)
                                .copied()
                                .unwrap_or_default();
                        }
                        let available = restorable(preview, category);
                        let detail = if available {
                            preview
                                .counts
                                .get(&category)
                                .map(ToString::to_string)
                                .unwrap_or_default()
                        } else {
                            let message = words(lang, "backupImport", "meshRoutingBlocked");
                            if preview.mesh_routing_owner_server_ids.is_empty() {
                                message.to_owned()
                            } else {
                                let names = preview.mesh_routing_owner_server_ids.join(", ");
                                format!(
                                    "{message} {}",
                                    interpolate(
                                        words(lang, "backupImport", "meshRoutingOwners"),
                                        "ids",
                                        &names
                                    )
                                )
                            }
                        };
                        row(category, labels, detail, checked, available)
                    })
                    .collect();
                let warning = restore_warning(lang, preview, absent, &selected, &merged);
                let scope = interpolate(
                    words(lang, "backupImport", "confirmScope"),
                    "categories",
                    &selected.join(" · "),
                );
                (
                    choices,
                    file_caption(lang, preview),
                    warning,
                    scope,
                    !selected.is_empty(),
                )
            }
            None => {
                let choices: Vec<_> = BACKUP_CATEGORIES
                    .into_iter()
                    .map(|category| {
                        row(
                            category,
                            category_label(lang, category, None),
                            String::new(),
                            self.export.contains(&category),
                            true,
                        )
                    })
                    .collect();
                let sensitive = [
                    BackupCategory::ManualNodes,
                    BackupCategory::MeshNodes,
                    BackupCategory::Subscriptions,
                ]
                .iter()
                .any(|category| self.export.contains(category));
                let warning = if sensitive {
                    catalog(lang, &["settings", "backup", "sensitiveExportHint"])
                } else {
                    ""
                };
                (
                    choices,
                    String::new(),
                    warning.to_owned(),
                    String::new(),
                    !self.export.is_empty(),
                )
            }
        };
        let feedback = match self.feedback {
            None => String::new(),
            Some(Feedback::Exported) => {
                catalog(lang, &["settings", "advanced", "backup", "exportSuccess"]).into()
            }
            Some(Feedback::Restored { unavailable: 0 }) => {
                words(lang, "backupImport", "restoreSuccess").into()
            }
            Some(Feedback::Restored { unavailable }) => interpolate(
                words(lang, "backupImport", "interfaceFallbackDone"),
                "n",
                &unavailable.to_string(),
            ),
            Some(Feedback::Error(code)) => error_text(lang, code),
        };
        BackupModel {
            choices: ModelRc::new(VecModel::from(choices)),
            preview: self.preview.is_some(),
            confirming: self.confirmation == Confirmation::Restore,
            discarding: matches!(
                self.confirmation,
                Confirmation::DiscardPage | Confirmation::DiscardPreview
            ),
            leave_after_discard: self.confirmation == Confirmation::DiscardPage,
            previous_available: self.previous_available(),
            previous_notice: self.previous_notice(lang).into(),
            #[cfg(desktop)]
            previous_recovery: matches!(
                self.previous_profile,
                Some(StartupProfileNotice::ImportWithRecovery)
            ),
            #[cfg(not(desktop))]
            previous_recovery: false,
            busy: self.busy,
            all_selected: self.export.len() == BACKUP_CATEGORIES.len(),
            can_submit,
            file_caption: caption.into(),
            warning: warning.into(),
            confirmation_scope: scope.into(),
            feedback: feedback.into(),
            failed: matches!(self.feedback, Some(Feedback::Error(_))),
            system_backup: self.system_backup_model(lang),
        }
    }

    fn previous_available(&self) -> bool {
        #[cfg(desktop)]
        return matches!(
            self.previous_profile,
            Some(StartupProfileNotice::Import | StartupProfileNotice::ImportWithRecovery)
        );
        #[cfg(not(desktop))]
        false
    }

    fn previous_notice(&self, _lang: Lang) -> &'static str {
        #[cfg(desktop)]
        if let Some(notice) = self.previous_profile {
            let key = match notice {
                StartupProfileNotice::Import => "previousNotice",
                StartupProfileNotice::ImportWithRecovery => "previousRecovery",
                StartupProfileNotice::Unreadable => "previousUnreadable",
                StartupProfileNotice::MeshRetained => "meshRetained",
            };
            return words(_lang, "backupImport", key);
        }
        ""
    }

    fn system_backup_model(&self, _lang: Lang) -> SystemBackupModel {
        #[cfg(target_os = "android")]
        {
            let error = match self.system_backup.failed {
                Some(SystemBackupOperation::Read) => catalog(
                    _lang,
                    &["mobileSettings", "backup", "systemBackupReadFailed"],
                ),
                Some(SystemBackupOperation::Set(_)) => words(_lang, "common", "saveFailed"),
                None => "",
            };
            SystemBackupModel {
                visible: true,
                available: self.system_backup.enabled.is_some(),
                pending: self.system_backup.pending,
                checked: self.system_backup.enabled == Some(true),
                error: error.into(),
            }
        }
        #[cfg(not(target_os = "android"))]
        SystemBackupModel::default()
    }
}

fn toggle(
    selected: &mut BTreeSet<BackupCategory>,
    category: BackupCategory,
    link_dns_resources: bool,
) {
    use BackupCategory::{DnsResources, DnsRules};

    if selected.remove(&category) {
        if link_dns_resources && category == DnsResources {
            selected.remove(&DnsRules);
        }
    } else {
        selected.insert(category);
        if link_dns_resources && category == DnsRules {
            selected.insert(DnsResources);
        }
    }
}

#[cfg(test)]
mod tests;

fn restorable(preview: &BackupPreview, category: BackupCategory) -> bool {
    preview.available.contains(&category) && !preview.blocked_categories.contains(&category)
}

fn row(
    category: BackupCategory,
    label: String,
    detail: String,
    selected: bool,
    available: bool,
) -> BackupChoiceRow {
    BackupChoiceRow {
        id: category.as_str().into(),
        label: label.into(),
        detail: detail.into(),
        selected,
        available,
    }
}

fn catalog(lang: Lang, path: &[&str]) -> &'static str {
    path.iter()
        .fold(locale_catalog(lang), |value, key| &value[*key])
        .as_str()
        .unwrap_or_default()
}

fn error_text(lang: Lang, code: &str) -> String {
    let field: &[&str] = match code {
        "invalidRuleResources" => &["settings", "section", "ruleResources"],
        "invalidNetworkProfiles" => &["rules", "networkProfile", "title"],
        "invalidCustomAppPresets" => &["settings", "section", "customAppPresets"],
        "invalidBypassLANList" => &["settings", "section", "bypassLanList"],
        "DNS_DEPENDENCY_INVALID" => {
            return catalog(lang, &["errors", "dnsDependencyInvalid"]).into()
        }
        _ => {
            let text = catalog(lang, &["backupImport", "error", code]);
            return if text.is_empty() {
                catalog(lang, &["backupImport", "error", "unknown"]).into()
            } else {
                text.into()
            };
        }
    };
    format!(
        "{} · {}",
        catalog(lang, field),
        catalog(lang, &["backupImport", "error", "configValidationFailed"])
    )
}

fn copy(lang: Lang) -> BackupCopy {
    BackupCopy {
        title: catalog(lang, &["settings", "nav", "backup"]).into(),
        intro: catalog(lang, &["settings", "backup", "actionsHelp"]).into(),
        select_all: catalog(lang, &["settings", "advanced", "backup", "selectAll"]).into(),
        export_button: catalog(lang, &["settings", "backup", "exportSelected"]).into(),
        import_button: catalog(lang, &["settings", "backup", "import"]).into(),
        previous_action: words(lang, "backupImport", "previewPrevious").into(),
        drop_hint: if cfg!(desktop) {
            words(lang, "backupImport", "pickHint").into()
        } else {
            Default::default()
        },
        restore: words(lang, "backupImport", "restoreSelected").into(),
        discard_title: words(lang, "backupImport", "discardTitle").into(),
        discard_message: words(lang, "backupImport", "discardMsg").into(),
        discard_button: words(lang, "node", "discard").into(),
        confirm_title: words(lang, "backupImport", "confirmTitle").into(),
        cancel: words(lang, "common", "cancel").into(),
        busy: words(lang, "common", "loading").into(),
        system_group: catalog(lang, &["mobileSettings", "backup", "systemBackupGroup"]).into(),
        system_title: catalog(lang, &["mobileSettings", "backup", "systemBackupTitle"]).into(),
        system_description: catalog(lang, &["mobileSettings", "backup", "systemBackupDesc"]).into(),
        system_help_title: catalog(lang, &["mobileSettings", "backup", "systemBackupHelpTitle"])
            .into(),
        system_help: catalog(lang, &["mobileSettings", "backup", "systemBackupDetails"]).into(),
        saving: words(lang, "common", "saving").into(),
        close: words(lang, "common", "close").into(),
    }
}

fn category_label(lang: Lang, category: BackupCategory, preview: Option<&BackupPreview>) -> String {
    if let Some(tables) = preview.and_then(|item| item.standalone_tables.get(category.as_str())) {
        let labels: Vec<_> = tables
            .iter()
            .filter_map(|table| {
                let keys: &[&str] = match *table {
                    "networkProfiles" => &["rules", "networkProfile", "title"],
                    "customRuleSets" => &["rules", "cat", "ruleset"],
                    "ruleResources" => &["settings", "section", "ruleResources"],
                    "customAppPresets" => &["settings", "section", "customAppPresets"],
                    _ => return None,
                };
                Some(catalog(lang, keys))
            })
            .filter(|label| !label.is_empty())
            .collect();
        if !labels.is_empty() {
            return labels.join(" · ");
        }
    }
    use BackupCategory::*;
    let keys: &[&str] = match category {
        ManualNodes => &["settings", "advanced", "backup", "manualNodes"],
        MeshNodes => &["settings", "advanced", "backup", "meshNodes"],
        AppRules => &["settings", "advanced", "backup", "appRules"],
        GeneralSettings => &["settings", "advanced", "backup", "generalSettings"],
        Subscriptions => &["settings", "backup", "catSubscriptions"],
        CustomRules => &["settings", "backup", "catCustomRules"],
        DnsRules => &["settings", "backup", "catDnsRules"],
        DnsResources => &["settings", "backup", "catDnsResources"],
        MeshRouting => &["settings", "backup", "catMeshRouting"],
    };
    catalog(lang, keys).to_owned()
}

fn interpolate(template: &str, key: &str, value: &str) -> String {
    template.replace(&format!("{{{{{key}}}}}"), value)
}

fn restore_warning(
    lang: Lang,
    preview: &BackupPreview,
    absent: usize,
    selected: &[String],
    merged: &[String],
) -> String {
    let mut lines = Vec::new();
    if preview.rule_changes.adjusted != 0 || preview.rule_changes.skipped != 0 {
        let message = interpolate(
            words(lang, "backupImport", "ruleChanges"),
            "adjusted",
            &preview.rule_changes.adjusted.to_string(),
        );
        lines.push(interpolate(
            &message,
            "skipped",
            &preview.rule_changes.skipped.to_string(),
        ));
    }
    if !selected.is_empty() {
        let message = if merged.is_empty() {
            words(lang, "backupImport", "replaceWarn").to_owned()
        } else if merged.len() == selected.len() {
            words(lang, "backupImport", "mergeWarn").to_owned()
        } else {
            interpolate(
                words(lang, "backupImport", "mixedWarn"),
                "categories",
                &merged.join(" · "),
            )
        };
        lines.push(message);
    }
    if absent != 0 {
        lines.push(interpolate(
            words(lang, "backupImport", "interfaceFallbackWarn"),
            "n",
            &absent.to_string(),
        ));
    }
    lines.join("\n")
}

fn file_caption(lang: Lang, preview: &BackupPreview) -> String {
    let display = preview
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let display = display.or_else(|| {
        if preview.file_path.starts_with("content:") {
            return None;
        }
        preview
            .file_path
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
    });
    display.map_or_else(
        || words(lang, "backupImport", "selectedFile").to_owned(),
        |name| interpolate(words(lang, "backupImport", "fileLabel"), "name", name),
    )
}
