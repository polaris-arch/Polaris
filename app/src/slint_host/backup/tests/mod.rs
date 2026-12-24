use std::collections::BTreeSet;

use polaris_store::backup::BackupCategory::{CustomRules, DnsResources, DnsRules};

use super::toggle;

#[test]
fn dns_rules_select_their_resources_and_resources_can_be_selected_alone() {
    let mut selected = BTreeSet::from([CustomRules]);
    toggle(&mut selected, DnsRules, true);
    assert_eq!(
        selected,
        BTreeSet::from([CustomRules, DnsRules, DnsResources])
    );

    toggle(&mut selected, DnsResources, true);
    assert_eq!(selected, BTreeSet::from([CustomRules]));

    toggle(&mut selected, DnsResources, true);
    assert_eq!(selected, BTreeSet::from([CustomRules, DnsResources]));
    toggle(&mut selected, DnsRules, true);
    toggle(&mut selected, DnsRules, true);
    assert_eq!(selected, BTreeSet::from([CustomRules, DnsResources]));
}

#[test]
fn older_backups_and_standalone_tables_keep_independent_selections() {
    let mut selected = BTreeSet::new();
    toggle(&mut selected, DnsRules, false);
    assert_eq!(selected, BTreeSet::from([DnsRules]));

    selected.insert(DnsResources);
    toggle(&mut selected, DnsResources, false);
    assert_eq!(selected, BTreeSet::from([DnsRules]));
}

#[cfg(target_os = "android")]
#[test]
fn android_system_backup_publishes_the_readback_after_a_write() {
    use super::{BackupView, Lang, SystemBackup, SystemBackupOperation::Set};

    let mut view = BackupView {
        system_backup: SystemBackup::from_receipts(Set(true), Ok(()), Ok(false)),
        ..Default::default()
    };
    let rejected = view.system_backup_model(Lang::EnUS);
    assert!(rejected.available);
    assert!(!rejected.checked);
    assert!(!rejected.pending);
    assert!(!rejected.error.is_empty());

    view.system_backup = SystemBackup::from_receipts(Set(true), Ok(()), Ok(true));
    let saved = view.system_backup_model(Lang::EnUS);
    assert!(saved.available);
    assert!(saved.checked);
    assert!(saved.error.is_empty());

    view.system_backup =
        SystemBackup::from_receipts(Set(false), Err("write failed".into()), Ok(false));
    let failed = view.system_backup_model(Lang::EnUS);
    assert!(failed.available);
    assert!(!failed.checked);
    assert!(!failed.error.is_empty());

    view.system_backup = SystemBackup::from_receipts(Set(false), Ok(()), Err("read failed".into()));
    let unknown = view.system_backup_model(Lang::EnUS);
    assert!(!unknown.available);
    assert!(matches!(
        view.system_backup.failed,
        Some(super::SystemBackupOperation::Read)
    ));
}

#[cfg(target_os = "android")]
#[test]
fn android_replacement_keeps_the_existing_backup_completion_channel() {
    use super::{BackupView, Completion, Confirmation, Feedback};

    let mut original = BackupView::default();
    assert!(original.take_for_android_recreation(true).is_none());
    original.epoch = 7;
    original.busy = true;
    original.dirty = false;
    original.confirmation = Confirmation::Restore;
    let sender = original.sender.clone();

    assert!(original.take_for_android_recreation(false).is_none());
    let mut replacement = original.take_for_android_recreation(true).unwrap();
    // A second rotation before the first unlocked frame still owns the picker result.
    let mut replacement = replacement.take_for_android_recreation(false).unwrap();
    assert!(replacement.reopen_after_recreation);
    assert!(replacement.busy);
    assert!(replacement.dirty);
    assert!(replacement.confirmation == Confirmation::None);

    sender
        .send((7, Completion::Export(Ok(Some("content://backup".into())))))
        .ok()
        .expect("the original operation still has a receiver");
    assert!(original.replies.try_recv().is_err());
    let (epoch, reply) = replacement.replies.try_recv().unwrap();
    assert_eq!(epoch, replacement.epoch);
    replacement.receive(reply);
    assert!(matches!(replacement.feedback, Some(Feedback::Exported)));
}
