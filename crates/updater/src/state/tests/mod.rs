use super::*;

#[test]
fn happy_path_full_cycle() {
    // Idle → Checking → Ready → Verifying → Installing → Idle
    let s = UpdateState::Idle;
    let s = s.start_check().unwrap();
    assert_eq!(s, UpdateState::Checking);
    let s = s.found().unwrap();
    assert_eq!(s, UpdateState::Ready);
    let s = s.start_verify().unwrap();
    assert_eq!(s, UpdateState::Verifying);
    let s = s.start_install().unwrap();
    assert_eq!(s, UpdateState::Installing);
    let s = s.installed().unwrap();
    assert_eq!(s, UpdateState::Idle);
}

#[test]
fn not_found_returns_idle() {
    let s = UpdateState::Idle
        .start_check()
        .unwrap()
        .not_found()
        .unwrap();
    assert_eq!(s, UpdateState::Idle);
}

#[test]
fn error_can_retry() {
    let s = UpdateState::Idle.start_check().unwrap().with_error();
    assert_eq!(s, UpdateState::Error);
    let s = s.retry().unwrap();
    assert_eq!(s, UpdateState::Checking);
}

#[test]
fn any_state_can_reset() {
    for s in [
        UpdateState::Idle,
        UpdateState::Checking,
        UpdateState::Ready,
        UpdateState::Verifying,
        UpdateState::Installing,
        UpdateState::Error,
    ] {
        assert_eq!(s.reset(), UpdateState::Idle, "reset from {s:?}");
    }
}

#[test]
fn any_state_can_error() {
    for s in [
        UpdateState::Idle,
        UpdateState::Checking,
        UpdateState::Ready,
        UpdateState::Verifying,
        UpdateState::Installing,
    ] {
        assert_eq!(s.with_error(), UpdateState::Error, "error from {s:?}");
    }
}

#[test]
fn invalid_transitions_rejected() {
    // Idle 不能直接 found（须先 start_check）。
    assert_eq!(
        UpdateState::Idle.found(),
        Err(UpdateStateError {
            from: UpdateState::Idle,
            to: UpdateState::Ready,
        })
    );
    // Ready 不能再 start_check（活跃态防重入）。
    assert_eq!(
        UpdateState::Ready.start_check(),
        Err(UpdateStateError {
            from: UpdateState::Ready,
            to: UpdateState::Checking,
        })
    );
    // Checking 不能直接 start_install（须先 found → start_verify）。
    assert_eq!(
        UpdateState::Checking.start_install(),
        Err(UpdateStateError {
            from: UpdateState::Checking,
            to: UpdateState::Installing,
        })
    );
    // Verifying 不能直接 installed（须先 start_install）。
    assert_eq!(
        UpdateState::Verifying.installed(),
        Err(UpdateStateError {
            from: UpdateState::Verifying,
            to: UpdateState::Idle,
        })
    );
    // 非 Error 态不能 retry。
    assert_eq!(
        UpdateState::Idle.retry(),
        Err(UpdateStateError {
            from: UpdateState::Idle,
            to: UpdateState::Checking,
        })
    );
}

#[test]
fn is_active_and_terminal() {
    assert!(!UpdateState::Idle.is_active());
    assert!(UpdateState::Checking.is_active());
    assert!(UpdateState::Ready.is_active());
    assert!(UpdateState::Verifying.is_active());
    assert!(UpdateState::Installing.is_active());
    assert!(!UpdateState::Error.is_active());

    assert!(UpdateState::Ready.is_terminal());
    assert!(UpdateState::Error.is_terminal());
    assert!(!UpdateState::Idle.is_terminal());
    assert!(!UpdateState::Checking.is_terminal());
}

#[test]
fn popup_phase_mapping() {
    // 移植自 Polaris popup phase 选择：done 态对应 Ready，error 对应 Error，其余 progress。
    assert_eq!(UpdateState::Idle.popup_phase(), PopupPhase::Progress);
    assert_eq!(UpdateState::Checking.popup_phase(), PopupPhase::Progress);
    assert_eq!(UpdateState::Ready.popup_phase(), PopupPhase::Done);
    assert_eq!(UpdateState::Verifying.popup_phase(), PopupPhase::Progress);
    assert_eq!(UpdateState::Installing.popup_phase(), PopupPhase::Progress);
    assert_eq!(UpdateState::Error.popup_phase(), PopupPhase::Error);
}

#[test]
fn display_strings() {
    assert_eq!(UpdateState::Idle.to_string(), "idle");
    assert_eq!(UpdateState::Checking.to_string(), "checking");
    assert_eq!(UpdateState::Ready.to_string(), "ready");
    assert_eq!(UpdateState::Verifying.to_string(), "verifying");
    assert_eq!(UpdateState::Installing.to_string(), "installing");
    assert_eq!(UpdateState::Error.to_string(), "error");
    assert_eq!(PopupPhase::Remind.to_string(), "remind");
    assert_eq!(PopupPhase::Progress.to_string(), "progress");
    assert_eq!(PopupPhase::Done.to_string(), "done");
    assert_eq!(PopupPhase::NoUpdate.to_string(), "noupdate");
    assert_eq!(PopupPhase::Error.to_string(), "error");
}
