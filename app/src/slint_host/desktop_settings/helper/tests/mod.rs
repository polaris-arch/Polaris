use super::*;

#[test]
fn startup_feedback_distinguishes_cancelled_authorization_from_registration_failure() {
    for lang in [Lang::ZhCN, Lang::ZhTW, Lang::EnUS, Lang::Ru, Lang::Fa] {
        let cancelled = HelperView::action_feedback(lang, Some(Code::Cancelled));
        let incomplete = HelperView::action_feedback(lang, Some(Code::AuthorizationIncomplete));
        let registration = HelperView::action_feedback(lang, Some(Code::RegistrationFailed));
        assert!(!cancelled.is_empty() && !incomplete.is_empty() && !registration.is_empty());
        assert_ne!(cancelled, registration);
        assert_ne!(incomplete, registration);
    }
}

fn legacy() -> Status {
    Status {
        selected_core: None,
        supported: true,
        installed: true,
        ready: false,
        upgradeable: true,
        version: Some(2),
        expected_protocol_version: 3,
        helper_build_id: None,
        expected_build_id: String::new(),
        loaded: None,
        needs_repair: false,
        background_disabled: false,
        path_mismatch: false,
        installed_singbox_path: None,
    }
}

#[test]
fn opens_read_only_and_requires_a_new_activation_for_mutation() {
    let mut state = State::default();
    let now = Instant::now();
    assert!(matches!(
        state.command(Action::OpenHelper, Platform::Mac, now),
        Some(Operation::Read)
    ));
    assert!(state
        .command(Action::InstallHelper, Platform::Mac, now)
        .is_none());
    state.busy = false;
    assert!(state
        .command(Action::InstallHelper, Platform::Mac, now)
        .is_none());
    let mut status = legacy();
    status.needs_repair = true;
    state.status = Some(status);
    assert!(matches!(
        state.command(Action::RepairHelper, Platform::Mac, now),
        Some(Operation::Install(Some(Mode::Repair))),
    ));
}

#[test]
fn helper_recovery_shortcuts_follow_the_observed_problem() {
    use crate::runtime::helper::SelectedCoreSnapshot;
    use slint::Model;

    let helper = HelperView::default();
    let actions = |platform| {
        let model = helper.model(Lang::EnUS, platform);
        model
            .actions
            .iter()
            .chain(model.admission_actions.iter())
            .chain(model.failure_actions.iter())
            .map(|item| item.action)
            .collect::<Vec<_>>()
    };
    let mut status = legacy();
    status.background_disabled = true;
    {
        let mut state = helper.0.lock().unwrap();
        state.open = true;
        state.status = Some(status);
    }
    assert!(actions(Platform::Mac).contains(&Action::CopyHelperLoginItems));
    assert!(!actions(Platform::Linux).contains(&Action::CopyHelperLoginItems));
    assert!(!actions(Platform::Mac).contains(&Action::ViewHelperLogs));

    {
        let mut state = helper.0.lock().unwrap();
        state.error = Some(Code::RegistrationFailed);
        let status = state.status.as_mut().unwrap();
        status.background_disabled = false;
        status.selected_core = Some(SelectedCoreSnapshot {
            id: "selected".into(),
            version: String::new(),
            provider_fingerprint: String::new(),
            state: SelectedCoreState::Unavailable,
            admission: Some("UnsupportedCapability".into()),
        });
    }
    let recovery = actions(Platform::Mac);
    assert!(recovery.contains(&Action::OpenHelperUpdate));
    assert!(recovery.contains(&Action::ViewHelperLogs));
    assert!(!recovery.contains(&Action::RepairHelper));
    helper
        .0
        .lock()
        .unwrap()
        .status
        .as_mut()
        .unwrap()
        .selected_core
        .as_mut()
        .unwrap()
        .admission = Some("Busy".into());
    assert!(!actions(Platform::Mac).contains(&Action::OpenHelperUpdate));
    {
        let mut state = helper.0.lock().unwrap();
        let status = state.status.as_mut().unwrap();
        status.selected_core.as_mut().unwrap().admission = None;
        status.upgradeable = false;
        status.version = Some(status.expected_protocol_version);
    }
    for platform in [Platform::Mac, Platform::Linux, Platform::Win] {
        let recovery = actions(platform);
        assert!(recovery.contains(&Action::ReadHelper));
        assert!(!recovery.contains(&Action::InstallHelper));
        assert!(!recovery.contains(&Action::RepairHelper));
    }
    {
        let mut state = helper.0.lock().unwrap();
        let status = state.status.as_mut().unwrap();
        status.installed = false;
        status.version = None;
    }
    assert!(actions(Platform::Mac).contains(&Action::InstallHelper));
    {
        let mut state = helper.0.lock().unwrap();
        let status = state.status.as_mut().unwrap();
        status.installed = true;
        status.needs_repair = true;
    }
    assert!(actions(Platform::Mac).contains(&Action::RepairHelper));
}

#[test]
fn ready_helper_separates_status_and_optional_maintenance() {
    use slint::Model;
    use Action::*;

    for platform in [Platform::Mac, Platform::Win, Platform::Linux] {
        let helper = HelperView::default();
        let available = Status {
            ready: true,
            upgradeable: false,
            version: Some(3),
            ..legacy()
        };
        let now = Instant::now();
        let command = |action| helper.0.lock().unwrap().command(action, platform, now);
        assert!(matches!(command(OpenHelper), Some(Operation::Read)));
        helper
            .0
            .lock()
            .unwrap()
            .complete(Operation::Read, None, Some(available.clone()));
        for lang in [Lang::ZhCN, Lang::ZhTW, Lang::EnUS, Lang::Ru, Lang::Fa] {
            let model = helper.model(lang, platform);
            assert!(model.detail.is_empty() && !model.ready_hint.is_empty());
            assert!(!model.maintenance.is_empty());
            assert_eq!(model.actions.row_count(), 1);
            assert_eq!(model.actions.row_data(0).unwrap().action, ReadHelper);
            assert_eq!(model.uninstall.action, UninstallHelper);
            assert!(!model.uninstall.checked && !model.uninstall.detail.is_empty());
        }
        assert!(command(UninstallHelper).is_none());
        let armed = helper.model(Lang::EnUS, platform);
        assert!(armed.uninstall.checked && !armed.uninstall.detail.is_empty());
        assert!(matches!(command(ReadHelper), Some(Operation::Read)));
        helper.0.lock().unwrap().complete(
            Operation::Read,
            None,
            Some(Status {
                ready: false,
                ..available
            }),
        );
        let offline = helper.model(Lang::EnUS, platform);
        assert!(offline.ready_hint.is_empty() && offline.maintenance.is_empty());
        assert!(!offline.uninstall.checked && !offline.detail.is_empty());
        assert!(offline
            .actions
            .iter()
            .any(|row| row.action == InstallHelper && row.checked));
    }
}

#[test]
fn helper_diagnostics_compare_observed_and_expected_identity_in_place() {
    use slint::Model;

    let helper = HelperView::default();
    let mut status = legacy();
    status.helper_build_id = Some("observed-build".into());
    status.expected_build_id = "bundled-build".into();
    {
        let mut state = helper.0.lock().unwrap();
        state.open = true;
        state.status = Some(status);
    }
    let detail = |label| {
        helper
            .model(Lang::EnUS, Platform::Linux)
            .observations
            .iter()
            .find(|row| row.label.as_str() == label)
            .unwrap()
            .detail
    };
    assert_eq!(
        detail("Compatibility version").as_str(),
        "Observed · 2\nExpected · 3",
    );
    assert_eq!(
        detail("Build ID").as_str(),
        "Observed · observed-build\nExpected · bundled-build",
    );

    {
        let mut state = helper.0.lock().unwrap();
        let status = state.status.as_mut().unwrap();
        status.version = None;
        status.helper_build_id = None;
    }
    let unknown = super::super::locale_text(Lang::EnUS, "helper.checkUnknown");
    assert_eq!(
        detail("Compatibility version").as_str(),
        format!("Observed · {unknown}\nExpected · 3"),
    );
    assert_eq!(
        detail("Build ID").as_str(),
        format!("Observed · {unknown}\nExpected · bundled-build"),
    );
}

#[test]
fn migration_requires_typed_deferral_explicit_review_and_current_eligibility() {
    let now = Instant::now();
    let mut state = State {
        open: true,
        status: Some(legacy()),
        ..State::default()
    };
    assert!(state
        .command(Action::ReviewHelperMigration, Platform::Mac, now)
        .is_none());
    assert!(!state.migration);
    state.error = Some(Code::UpgradeDeferred);
    assert!(state
        .command(Action::ConfirmHelperMigration, Platform::Mac, now)
        .is_none());
    assert!(state
        .command(Action::ReviewHelperMigration, Platform::Win, now)
        .is_none());
    assert!(!state.migration);
    assert!(state
        .command(Action::ReviewHelperMigration, Platform::Linux, now)
        .is_none());
    assert!(state.migration);
    state.status.as_mut().unwrap().upgradeable = false;
    assert!(state
        .command(Action::ConfirmHelperMigration, Platform::Linux, now)
        .is_none());
    state.status = Some(legacy());
    assert!(matches!(
        state.command(Action::ConfirmHelperMigration, Platform::Linux, now),
        Some(Operation::Install(Some(Mode::StopAndUpgrade))),
    ));
}

#[test]
fn uninstall_requires_two_activations_while_visible() {
    let now = Instant::now();
    let mut state = State {
        open: true,
        status: Some(legacy()),
        ..State::default()
    };
    assert!(state
        .command(Action::UninstallHelper, Platform::Win, now)
        .is_none());
    state.close();
    state.open = true;
    assert!(state
        .command(Action::UninstallHelper, Platform::Win, now)
        .is_none());
    assert!(state
        .command(
            Action::UninstallHelper,
            Platform::Win,
            now + Duration::from_millis(2600)
        )
        .is_none());
    assert!(matches!(
        state.command(
            Action::UninstallHelper,
            Platform::Win,
            now + Duration::from_millis(2601)
        ),
        Some(Operation::Uninstall),
    ));
}

#[test]
fn partial_cleanup_survives_absent_status_and_cancelled_retry_until_success() {
    use slint::Model;
    use Action::*;

    let helper = HelperView::default();
    {
        let mut state = helper.0.lock().unwrap();
        state.open = true;
        state.status = Some(legacy());
    }
    let now = Instant::now();
    let command = |action| helper.0.lock().unwrap().command(action, Platform::Win, now);
    let complete = |operation, report, current| {
        helper
            .0
            .lock()
            .unwrap()
            .complete(operation, report, current);
    };
    let absent = Status {
        installed: false,
        upgradeable: false,
        version: None,
        ..legacy()
    };
    let receipt = |error_code: Option<Code>| HelperActionResult {
        success: error_code.is_none(),
        uninstall_effect: None,
        execution_diagnostic: None,
        error_code,
        diagnostic: None,
        status: absent.clone(),
    };
    let cleanup_actions = || {
        let model = helper.model(Lang::EnUS, Platform::Win);
        assert!(model
            .feedback
            .as_str()
            .contains(HelperView::action_feedback(
                Lang::EnUS,
                Some(Code::PartialCleanup)
            )));
        assert_eq!(model.actions.row_count(), 1);
        assert_eq!(model.actions.row_data(0).unwrap().action, ReadHelper);
        assert_eq!(model.uninstall.action, UninstallHelper);
        assert!(!model.uninstall.label.is_empty());
    };

    assert!(command(UninstallHelper).is_none());
    let uninstall = command(UninstallHelper).unwrap();
    complete(uninstall, Some(receipt(Some(Code::PartialCleanup))), None);
    cleanup_actions();

    assert!(matches!(command(ReadHelper), Some(Operation::Read)));
    complete(Operation::Read, None, Some(absent.clone()));
    cleanup_actions();
    assert!(command(InstallHelper).is_none());

    assert!(command(UninstallHelper).is_none());
    let uninstall = command(UninstallHelper).unwrap();
    complete(uninstall, Some(receipt(Some(Code::Cancelled))), None);
    cleanup_actions();
    assert!(helper
        .model(Lang::EnUS, Platform::Win)
        .feedback
        .as_str()
        .contains(HelperView::action_feedback(
            Lang::EnUS,
            Some(Code::Cancelled)
        )));

    assert!(command(UninstallHelper).is_none());
    let uninstall = command(UninstallHelper).unwrap();
    complete(uninstall, Some(receipt(None)), None);
    let model = helper.model(Lang::EnUS, Platform::Win);
    assert!(model.actions.iter().any(|row| row.action == InstallHelper));
    assert!(matches!(
        command(InstallHelper),
        Some(Operation::Install(None))
    ));
}
