use super::*;
use crate::{
    popup::{UpdateErrCode, UpdatePopupState},
    state::PopupPhase,
};

struct NoEffects;
impl PopupTransport for NoEffects {
    fn send_state(&self, _: &UpdatePopupState) -> Result<(), String> {
        Ok(())
    }
    fn set_content_height(&self, _: u32) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn shipped_wire_uses_the_current_phase_and_preserves_rejection_strings() {
    let mut session = PopupSession::new(NoEffects);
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
    let mut session = PopupSession::new(NoEffects);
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
    let mut session = PopupSession::new(NoEffects);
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
    let mut session = PopupSession::new(NoEffects);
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
    let mut reopened = PopupSession::new(NoEffects);
    reopened.open(UpdatePopupState::remind("v3", "v1"));
    assert_eq!(
        admit_popup_action(Some(&reopened), old_close),
        Err(PopupActionRejection::StaleWindow)
    );
    assert!(reopened.is_seeded());
}
