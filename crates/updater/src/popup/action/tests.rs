use super::*;
use crate::{
    popup::{UpdateErrCode, UpdatePopupState},
    state::PopupPhase,
};

use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};

#[derive(Default)]
struct NoEffects {
    close_attempts: AtomicUsize,
    close_refused: AtomicBool,
}
impl PopupTransport for NoEffects {
    fn send_state(&self, _: super::super::PopupPublication<'_>) -> Result<(), String> {
        Ok(())
    }
    fn set_content_height(&self, _: u32) -> Result<(), String> {
        Ok(())
    }
    fn enqueue_close(&self) -> Result<(), String> {
        self.close_attempts.fetch_add(1, Ordering::Relaxed);
        if self.close_refused.load(Ordering::Relaxed) {
            Err("fixture refused close".to_owned())
        } else {
            Ok(())
        }
    }
}

#[test]
fn shipped_wire_uses_the_current_phase_and_preserves_rejection_strings() {
    let mut session = PopupSession::new(NoEffects::default());
    let legacy = PopupActionInput::LegacyUnstamped;
    assert_eq!(
        admit_popup_action(Some(&session), legacy(PopupAction::Update))
            .unwrap_err()
            .wire(),
        "popup-closed"
    );
    let all_actions = [
        PopupAction::Update,
        PopupAction::Later,
        PopupAction::Skip,
        PopupAction::ViewLog,
        PopupAction::Cancel,
        PopupAction::Retry,
        PopupAction::ManualDownload,
        PopupAction::Close,
    ];
    for phase in PopupPhase::ALL {
        session.open(UpdatePopupState {
            phase,
            ..UpdatePopupState::default()
        });
        for action in all_actions {
            let result = admit_popup_action(Some(&session), legacy(action));
            if action.is_valid_for(phase) {
                assert_eq!(result.unwrap().action, action);
            } else {
                assert_eq!(result.unwrap_err().wire(), "invalid-for-phase");
            }
        }
    }
}

#[test]
fn same_phase_new_invitation_rejects_old_confirmation_even_if_the_button_stays() {
    let mut session = PopupSession::new(NoEffects::default());
    session.open(UpdatePopupState::remind_with_channel("v2", "v1", false));
    let old = session.view().unwrap().action_receipt();
    session
        .reuse(UpdatePopupState::remind_with_channel("v3-beta", "v1", true))
        .unwrap();
    for action in [
        PopupAction::Update,
        PopupAction::Skip,
        PopupAction::Later,
        PopupAction::ViewLog,
        PopupAction::Close,
    ] {
        assert_eq!(
            admit_popup_action(Some(&session), old.request(action)),
            Err(PopupActionRejection::StalePublication),
        );
    }
    let now = session.view().unwrap().action_receipt();
    assert_eq!(
        admit_popup_action(Some(&session), now.request(PopupAction::Update)),
        Ok(AcceptedPopupAction {
            action: PopupAction::Update,
            version: Some("v3-beta".into()),
            include_prerelease: Some(true),
        }),
    );
}

#[test]
fn replay_retains_the_frame_but_new_phase_only_accepts_corner_close_from_it() {
    let mut session = PopupSession::new(NoEffects::default());
    session.open(UpdatePopupState::remind_with_channel("v2", "v1", true));
    let old = session.view().unwrap().action_receipt();
    assert!(session.replay().unwrap());
    assert_eq!(
        admit_popup_action(Some(&session), old.request(PopupAction::ViewLog))
            .unwrap()
            .version
            .as_deref(),
        Some("v2")
    );
    session
        .reuse(UpdatePopupState::error(
            UpdateErrCode::RecheckFailed,
            "details",
        ))
        .unwrap();
    assert_eq!(
        admit_popup_action(Some(&session), old.request(PopupAction::Retry)),
        Err(PopupActionRejection::StalePublication)
    );
    assert_eq!(
        admit_popup_action(Some(&session), old.request(PopupAction::Close))
            .unwrap()
            .action,
        PopupAction::Close
    );
    let now = session.view().unwrap().action_receipt();
    let retry = admit_popup_action(Some(&session), now.request(PopupAction::Retry)).unwrap();
    assert_eq!(retry.version.as_deref(), Some("v2"));
    assert_eq!(retry.include_prerelease, Some(true));
}

#[test]
fn a_receipt_from_a_destroyed_window_cannot_even_close_a_reopened_owner() {
    let mut session = PopupSession::new(NoEffects::default());
    session.open(UpdatePopupState::no_update(Some("v2".into())));
    let old_close = session
        .view()
        .unwrap()
        .action_receipt()
        .request(PopupAction::Close);
    session.reset();
    assert_eq!(
        admit_popup_action(Some(&session), old_close),
        Err(PopupActionRejection::Closed)
    );
    let mut reopened = PopupSession::new(NoEffects::default());
    reopened.open(UpdatePopupState::remind("v3", "v1"));
    assert_eq!(
        admit_popup_action(Some(&reopened), old_close),
        Err(PopupActionRejection::StaleWindow)
    );
    assert!(reopened.is_seeded());
}

fn create_session() -> PopupSession<NoEffects> {
    let mut session = PopupSession::new(NoEffects::default());
    session.open(UpdatePopupState::remind("v2", "v1"));
    session
}

#[test]
fn admitted_close_cannot_close_a_replacement_invitation_or_window() {
    let mut session = create_session();
    let stale = session.view().unwrap().action_receipt();
    session.reuse(UpdatePopupState::remind("v3", "v1")).unwrap();
    let mut slot = Some(session);
    assert_eq!(
        stale.dismiss(&mut slot, PopupAction::Close, || -> Result<(), ()> {
            panic!("stale closed")
        }),
        Ok(false)
    );
    let fresh = slot.as_ref().unwrap().view().unwrap().action_receipt();
    let dismissed = fresh.dismiss(&mut slot, PopupAction::Close, || Ok::<_, ()>(()));
    assert_eq!(dismissed, Ok(true));
    slot = Some(create_session());
    assert_eq!(
        fresh.dismiss(&mut slot, PopupAction::Close, || -> Result<(), ()> {
            panic!("old window closed new")
        }),
        Ok(false)
    );
    assert!(slot.is_some());
}

#[test]
fn same_invitation_close_survives_progress_but_failed_enqueue_preserves_owner() {
    let mut session = create_session();
    let admitted = session.view().unwrap().action_receipt();
    let (op, _) = session.begin_operation(admitted).unwrap();
    session.publish_operation(op, UpdatePopupState::progress(25, None, None));
    let mut slot = Some(session);
    assert_eq!(
        admitted.dismiss(&mut slot, PopupAction::Close, || Err("refused")),
        Err("refused")
    );
    assert!(slot.is_some());
    assert_eq!(
        admitted.dismiss(&mut slot, PopupAction::Close, || Ok::<_, ()>(())),
        Ok(true)
    );
    assert!(slot.is_none());
}

#[test]
fn stale_operation_cannot_publish_into_replacement_or_arm_its_timer() {
    let mut session = create_session();
    let admitted = session.view().unwrap().action_receipt();
    let (old, _) = session.begin_operation(admitted).unwrap();
    session.reuse(UpdatePopupState::remind("v3", "v1")).unwrap();
    let replacement = session.view().unwrap().action_receipt();
    let (new, _) = session.begin_operation(replacement).unwrap();
    assert_eq!(
        session.publish_operation(old, UpdatePopupState::no_update(Some("v2".to_owned()))),
        (None, None)
    );
    assert_eq!(
        session.view().unwrap().body,
        crate::popup::projection::PopupBody::Progress {
            percentage: 0,
            transfer: None,
            mirror: false
        }
    );
    session.publish_operation(new, UpdatePopupState::progress(68, None, None));
    assert_eq!(session.last_state().unwrap().percentage, Some(68));
    assert!(session
        .publish_operation(new, UpdatePopupState::no_update(Some("v3".to_owned())))
        .0
        .is_some());
    session.publish_operation(new, UpdatePopupState::progress(99, None, None));
    assert_eq!(session.last_state().unwrap().phase, PopupPhase::NoUpdate);
    let mut reopened = create_session();
    let reopened_frame = reopened.view().unwrap().action_receipt();
    let (_current, _) = reopened.begin_operation(reopened_frame).unwrap();
    assert_eq!(
        reopened.publish_operation(new, UpdatePopupState::no_update(None)),
        (None, None)
    );
    assert_eq!(reopened.last_state().unwrap().percentage, Some(0));
}

#[test]
fn duplicate_admission_or_old_download_cannot_take_over_retry_in_same_invitation() {
    let mut session = create_session();
    let admitted = session.view().unwrap().action_receipt();
    let (first, _) = session.begin_operation(admitted).unwrap();
    assert_eq!(
        session.begin_operation(admitted),
        Err(PopupActionRejection::StalePublication)
    );
    session.publish_operation(
        first,
        UpdatePopupState::error(UpdateErrCode::RecheckFailed, ""),
    );
    let retry = session.view().unwrap().action_receipt();
    let (second, _) = session.begin_operation(retry).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        session.publish_operation(first, UpdatePopupState::no_update(None)),
        (None, None)
    );
    assert_eq!(session.last_state().unwrap().phase, PopupPhase::Progress);
    session.publish_operation(second, UpdatePopupState::progress(49, None, None));
    assert_eq!(session.last_state().unwrap().percentage, Some(49));
}

#[test]
fn delayed_confirmation_cannot_reserve_after_remind_replacement() {
    let mut session = create_session();
    let admitted = session.view().unwrap().action_receipt();
    session.reuse(UpdatePopupState::remind("v3", "v1")).unwrap();
    assert_eq!(
        session.begin_operation(admitted),
        Err(PopupActionRejection::StalePublication)
    );
    assert_eq!(session.last_state().unwrap().phase, PopupPhase::Remind);
}

#[test]
fn old_skip_cannot_override_update_but_corner_close_can_still_dismiss_it() {
    let mut session = create_session();
    let admitted = session.view().unwrap().action_receipt();
    session.begin_operation(admitted).unwrap();
    let mut slot = Some(session);
    assert_eq!(
        admitted.dismiss(&mut slot, PopupAction::Skip, || -> Result<(), ()> {
            panic!("stale skip")
        }),
        Ok(false),
    );
    assert_eq!(
        admitted.dismiss(&mut slot, PopupAction::Close, || Ok::<_, ()>(())),
        Ok(true)
    );
}

#[test]
fn web_action_receipt_text_is_canonical_and_preserves_rust_u64() {
    let receipt = PopupActionReceipt {
        generation: NonZeroU64::MAX,
        publication_revision: NonZeroU64::new(9_007_199_254_740_993).unwrap(),
        invitation_revision: NonZeroU64::new(1).unwrap(),
    };
    let wire = receipt.to_string();
    assert_eq!(wire, "18446744073709551615:9007199254740993:1");
    assert_eq!(PopupActionReceipt::from_wire(&wire), Some(receipt));
    for bad in [
        "0:1:1",
        "1:01:1",
        "1:+1:1",
        "1:1",
        "1:1:1:1",
        "1:1:18446744073709551616",
    ] {
        assert!(PopupActionReceipt::from_wire(bad).is_none(), "{bad}");
    }
}

#[test]
fn missing_bootstrap_cannot_bypass_live_progress_but_orphan_escape_and_stamped_close_still_work() {
    // The caller may claim a missing bootstrap at any time. It is not an
    // owner receipt, and the backend must not queue a live-window close.
    let mut session = create_session();
    let initial = session.view().unwrap().action_receipt();
    let (operation, _) = session.begin_operation(initial).unwrap();
    session.publish_operation(operation, UpdatePopupState::progress(42, None, None));
    let mut slot = Some(session);
    assert_eq!(
        dismiss_orphaned_popup(slot.as_ref(), || -> Result<(), ()> {
            panic!("an unstamped action cannot close a live progress window")
        }),
        Ok(false)
    );
    assert_eq!(
        slot.as_ref().unwrap().last_state().unwrap().percentage,
        Some(42)
    );
    assert_eq!(
        initial.dismiss(&mut slot, PopupAction::Close, || Ok::<_, ()>(())),
        Ok(true)
    );
    assert_eq!(
        dismiss_orphaned_popup(slot.as_ref(), || Ok::<_, ()>(())),
        Ok(true)
    );
}

#[test]
fn erased_owner_queues_same_invitation_close_once_on_its_exact_transport() {
    use super::super::RuntimePopupSession;
    let owned = Arc::new(NoEffects::default());
    let mut session = RuntimePopupSession::new(owned.clone());
    session.open(UpdatePopupState::remind("v2", "v1"));
    let first = session.view().unwrap().action_receipt();
    let transport = Arc::clone(session.transport());
    let erased: Arc<dyn PopupTransport + Send + Sync> = owned.clone();
    assert!(Arc::ptr_eq(&transport, &erased));

    let (operation, _) = session.begin_operation(first).unwrap();
    session.publish_operation(operation, UpdatePopupState::progress(36, None, None));
    let mut slot = Some(session);
    assert_eq!(
        first.dismiss(&mut slot, PopupAction::Close, || transport.enqueue_close()),
        Ok(true)
    );
    assert_eq!(
        first.dismiss(&mut slot, PopupAction::Close, || transport.enqueue_close()),
        Ok(false)
    );
    assert_eq!(owned.close_attempts.load(Ordering::Relaxed), 1);
    assert!(slot.is_none());
}

#[test]
fn erased_owner_does_not_touch_replaced_invitation_or_different_window() {
    use super::super::RuntimePopupSession;
    let owned = Arc::new(NoEffects::default());
    let mut session = RuntimePopupSession::new(owned.clone());
    session.open(UpdatePopupState::remind("v2", "v1"));
    let first = session.view().unwrap().action_receipt();
    session.reuse(UpdatePopupState::remind("v3", "v1")).unwrap();
    let next = session.view().unwrap().action_receipt();
    let mut slot = Some(session);
    let transport = slot.as_ref().unwrap().transport().clone();
    assert_eq!(
        first.dismiss(&mut slot, PopupAction::Close, || transport.enqueue_close()),
        Ok(false)
    );
    assert_eq!(owned.close_attempts.load(Ordering::Relaxed), 0);
    assert!(slot.is_some());

    let replacement = Arc::new(NoEffects::default());
    let mut reopened = RuntimePopupSession::new(replacement.clone());
    reopened.open(UpdatePopupState::remind("v3", "v1"));
    slot = Some(reopened);
    let fresh_transport = slot.as_ref().unwrap().transport().clone();
    assert_eq!(
        next.dismiss(&mut slot, PopupAction::Close, || fresh_transport
            .enqueue_close()),
        Ok(false)
    );
    assert_eq!(replacement.close_attempts.load(Ordering::Relaxed), 0);
    assert!(slot.is_some());
}

#[test]
fn erased_owner_keeps_exact_terminal_publication_if_enqueue_fails() {
    use super::super::RuntimePopupSession;
    let transport = Arc::new(NoEffects::default());
    transport.close_refused.store(true, Ordering::Relaxed);
    let mut session = RuntimePopupSession::new(transport.clone());
    session.open(UpdatePopupState::remind("v2", "v1"));
    let initial = session.view().unwrap().action_receipt();
    let (operation, _) = session.begin_operation(initial).unwrap();
    let (terminal, _) =
        session.publish_operation(operation, UpdatePopupState::no_update(Some("v2".into())));
    let terminal = terminal.unwrap();
    let effect = session.transport().clone();
    let mut slot = Some(session);
    assert_eq!(
        terminal.dismiss(&mut slot, || effect.enqueue_close()),
        Err("fixture refused close".to_owned())
    );
    assert!(terminal.matches(slot.as_ref().unwrap()));
    assert_eq!(slot.as_ref().unwrap().replay(), Ok(true));
    assert!(terminal.matches(slot.as_ref().unwrap()));

    transport.close_refused.store(false, Ordering::Relaxed);
    assert_eq!(
        terminal.dismiss(&mut slot, || effect.enqueue_close()),
        Ok(true)
    );
    assert_eq!(
        terminal.dismiss(&mut slot, || effect.enqueue_close()),
        Ok(false)
    );
    assert!(slot.is_none());
    assert_eq!(transport.close_attempts.load(Ordering::Relaxed), 2);
}
