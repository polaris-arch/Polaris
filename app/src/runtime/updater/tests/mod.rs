use super::*;
use crate::test_support::TestDir;

fn rt(dir: &Path) -> UpdaterRuntime {
    UpdaterRuntime::new(dir.to_path_buf())
}

#[derive(Default)]
struct PopupCloseProbe {
    attempts: std::sync::atomic::AtomicUsize,
    replayed: std::sync::atomic::AtomicUsize,
    refuses_close: std::sync::atomic::AtomicBool,
}

impl polaris_updater::popup::PopupTransport for PopupCloseProbe {
    fn send_state(&self, _: polaris_updater::popup::PopupPublication<'_>) -> Result<(), String> {
        self.replayed
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn enqueue_close(&self) -> Result<(), String> {
        use std::sync::atomic::Ordering::Relaxed;
        self.attempts.fetch_add(1, Relaxed);
        if self.refuses_close.load(Relaxed) {
            return Err("fixture refused close".to_owned());
        }
        Ok(())
    }
}

#[test]
fn updater_popup_action_closes_only_the_current_bound_presentation() {
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = TestDir::new("polaris-popup-owner-");
    let runtime = rt(tmp.path());
    let prior = Arc::new(PopupCloseProbe::default());
    let mut session = RuntimePopupSession::new(prior.clone());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    let stale = session.view().unwrap().action_receipt();
    let current = Arc::new(PopupCloseProbe::default());
    let mut replacement = RuntimePopupSession::new(current.clone());
    let _ = replacement.seed(UpdatePopupState::remind("v3", "v1"));
    let fresh = replacement.view().unwrap().action_receipt();
    *runtime.popup.lock().unwrap() = Some(replacement);

    assert_eq!(
        runtime.dismiss_popup_action(stale, PopupAction::Close, || Ok(())),
        Ok(false)
    );
    assert_eq!(current.attempts.load(Relaxed), 0);
    assert_eq!(
        runtime.dismiss_popup_action(fresh, PopupAction::Close, || Ok(())),
        Ok(true)
    );
    assert_eq!(
        runtime.dismiss_popup_action(fresh, PopupAction::Close, || Ok(())),
        Ok(false)
    );
    assert_eq!(current.attempts.load(Relaxed), 1);
    assert_eq!(prior.attempts.load(Relaxed), 0);
    assert!(runtime.popup.lock().unwrap().is_none());
}

#[test]
fn skip_failure_keeps_the_same_invitation_for_retry_and_rejects_stale_writes() {
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = TestDir::new("polaris-popup-skip-");
    let runtime = rt(tmp.path());
    let probe = Arc::new(PopupCloseProbe::default());
    let mut session = RuntimePopupSession::new(probe.clone());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    let receipt = session.view().unwrap().action_receipt();
    *runtime.popup.lock().unwrap() = Some(session);

    let skip = |result| runtime.dismiss_popup_action(receipt, PopupAction::Skip, || result);
    assert_eq!(skip(Err("write".into())), Err("write".into()));
    assert_eq!(probe.attempts.load(Relaxed), 0);
    assert_eq!(skip(Ok(())), Ok(true));
    assert_eq!(probe.attempts.load(Relaxed), 1);
    assert_eq!(
        runtime.dismiss_popup_action(receipt, PopupAction::Skip, || panic!("stale skip")),
        Ok(false)
    );
}

#[cfg(desktop)]
fn shown_update_version(runtime: &UpdaterRuntime, prerelease: bool) -> Option<String> {
    runtime.read_desktop_update_offer(prerelease, |version, _| version.to_owned())
}

#[cfg(desktop)]
#[test]
fn desktop_offer_survives_the_manual_reminder_and_requires_the_checked_release() {
    let tmp = TestDir::new("polaris-popup-notes-");
    let runtime = rt(tmp.path());
    runtime
        .custody
        .select(serde_json::json!({"version": "v1.1"}))
        .unwrap();
    runtime.offer_startup_update(true, "v1.1");
    runtime.dismiss_startup_update("v1.1");
    for (version, dismiss) in [
        ("v1.1", PopupAction::Close),
        ("v2", PopupAction::Later),
        ("v3", PopupAction::Close),
    ] {
        runtime
            .custody
            .select(serde_json::json!({"version": version, "releaseNotes": "notes"}))
            .unwrap();
        runtime
            .present_desktop_popup(
                UpdatePopupState::remind_with_channel(version, "v1", true),
                |state| {
                    let mut session =
                        RuntimePopupSession::new(Arc::new(PopupCloseProbe::default()));
                    let _ = session.seed(state);
                    Ok(session)
                },
            )
            .unwrap();
        let request = runtime
            .read_popup_frame(None, |frame| frame.action_receipt().request(dismiss))
            .unwrap();
        assert_eq!(
            runtime.dismiss_passive_popup_input(request),
            Some(Ok(PassivePopupDismissal::Dismissed))
        );
        assert_eq!(
            shown_update_version(&runtime, true).as_deref(),
            Some(version)
        );
        assert_eq!(shown_update_version(&runtime, false), None);
        assert_eq!(runtime.startup_update(), None);
    }
    assert_eq!(runtime.custody.read_selected_release("3", |_| ()), None);
    assert_eq!(
        runtime
            .custody
            .read_selected_release("v3", |info| info["releaseNotes"].clone()),
        Some(serde_json::json!("notes"))
    );
    let _ = runtime.progress_feed().record(serde_json::json!({
        "status": "error", "updateInfo": {"version": "v3"}
    }));
    assert_eq!(shown_update_version(&runtime, true).as_deref(), Some("v3"));
    runtime
        .custody
        .select(serde_json::json!({"version": "v1"}))
        .unwrap();
    assert_eq!(shown_update_version(&runtime, true), None);
}

#[cfg(desktop)]
#[test]
fn skipping_a_banner_closes_only_the_matching_reminder() {
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = TestDir::new("polaris-popup-banner-skip-");
    let runtime = rt(tmp.path());
    let probe = Arc::new(PopupCloseProbe::default());
    let mut session = RuntimePopupSession::new(probe.clone());
    let _ = session.seed(UpdatePopupState::remind_with_channel("v2", "v1", true));
    *runtime.popup.lock().unwrap() = Some(session);

    runtime.dismiss_update_reminder(false, "v2").unwrap();
    runtime.dismiss_update_reminder(true, "v3").unwrap();
    assert_eq!(probe.attempts.load(Relaxed), 0);
    runtime.dismiss_update_reminder(true, "v2").unwrap();
    assert_eq!(probe.attempts.load(Relaxed), 1);
    assert!(runtime.popup.lock().unwrap().is_none());

    let mut session = RuntimePopupSession::new(probe.clone());
    let _ = session.seed(UpdatePopupState::remind_with_channel("v2", "v1", true));
    runtime
        .custody
        .select(serde_json::json!({"version": "v2"}))
        .unwrap();
    runtime.offer_startup_update(true, "v2");
    assert_eq!(shown_update_version(&runtime, true).as_deref(), Some("v2"));
    session
        .reuse(UpdatePopupState::progress(0, None, None))
        .unwrap();
    *runtime.popup.lock().unwrap() = Some(session);
    runtime.dismiss_update_reminder(true, "v2").unwrap();
    assert_eq!(probe.attempts.load(Relaxed), 1);
    assert!(runtime.popup.lock().unwrap().is_some());
    assert_eq!(shown_update_version(&runtime, true), None);
}

#[test]
fn updater_terminal_popup_close_refusal_keeps_the_exact_publication() {
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = TestDir::new("polaris-popup-owner-");
    let runtime = rt(tmp.path());
    let probe = Arc::new(PopupCloseProbe::default());
    probe.refuses_close.store(true, Relaxed);
    let mut session = RuntimePopupSession::new(probe.clone());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    let init = session.view().unwrap().action_receipt();
    *runtime.popup.lock().unwrap() = Some(session);
    let operation = runtime.begin_popup_operation(init).unwrap();
    assert!(matches!(
        runtime.begin_popup_operation(init),
        Err(PopupActionRejection::StalePublication)
    ));
    let receipt = runtime
        .publish_popup_operation(operation, UpdatePopupState::no_update(Some("v2".into())))
        .unwrap();

    assert_eq!(
        runtime.dismiss_terminal_popup(receipt),
        Err("fixture refused close".to_owned())
    );
    assert!(receipt.matches(runtime.popup.lock().unwrap().as_ref().unwrap()));
    probe.refuses_close.store(false, Relaxed);
    assert_eq!(runtime.dismiss_terminal_popup(receipt), Ok(true));
    assert_eq!(runtime.dismiss_terminal_popup(receipt), Ok(false));
    assert_eq!(probe.attempts.load(Relaxed), 2);
}

#[cfg(desktop)]
fn settle_prepared<T>(future: impl std::future::Future<Output = T>) -> T {
    use std::task::{Context, Poll, Waker};
    let mut cx = Context::from_waker(Waker::noop());
    match std::pin::pin!(future).as_mut().poll(&mut cx) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fixture unexpectedly requested another poll"),
    }
}

#[cfg(desktop)]
#[test]
fn prepared_popup_recheck_keeps_the_original_invitation_for_update_and_retry() {
    use polaris_updater::{popup::UpdateErrCode, state::PopupPhase};
    use std::cell::Cell;
    use std::future::ready;

    let tmp = TestDir::new("polaris-popup-prepared-");
    let runtime = rt(tmp.path());
    let probe = Arc::new(PopupCloseProbe::default());
    let mut session = RuntimePopupSession::new(probe.clone());
    let _ = session.seed(UpdatePopupState::remind_with_channel(
        "v2.1-beta.1",
        "v2.0",
        true,
    ));
    let mut frame = session.view().unwrap().action_receipt();
    *runtime.popup.lock().unwrap() = Some(session);
    let visits = Cell::new(0);
    for action in [PopupAction::Update, PopupAction::Retry] {
        let request = frame.request(action);
        let prepared = settle_prepared(runtime.prepare_popup_intent(request, |accepted| {
            assert_eq!(accepted.action, action);
            assert_eq!(accepted.version.as_deref(), Some("v2.1-beta.1"));
            assert_eq!(accepted.include_prerelease, Some(true));
            let slot = runtime.popup.lock().unwrap();
            let state = slot.as_ref().unwrap().last_state().unwrap();
            assert_eq!(
                state.phase,
                PopupPhase::Progress,
                "reserve before any recheck"
            );
            visits.set(visits.get() + 1);
            ready(visits.get())
        }));
        let PreparedPopupIntent::Rechecked(accepted, operation, ordinal) = prepared else {
            panic!("real owner never processed {action:?}");
        };
        assert_eq!(accepted.version.as_deref(), Some("v2.1-beta.1"));
        assert_eq!(accepted.include_prerelease, Some(true));
        assert_eq!(ordinal, visits.get());
        assert!(matches!(
            settle_prepared(
                runtime.prepare_popup_intent(request, |_| -> std::future::Ready<()> {
                    panic!("duplicate must not start a second recheck")
                })
            ),
            PreparedPopupIntent::Rejected(PopupActionRejection::StalePublication)
        ));
        let _ = runtime.publish_popup_operation(
            operation,
            UpdatePopupState::error(UpdateErrCode::RecheckFailed, "fixture"),
        );
        frame = runtime
            .popup
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .view()
            .unwrap()
            .action_receipt();
    }
    assert_eq!(visits.get(), 2);
    assert_eq!(probe.attempts.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[cfg(desktop)]
#[test]
fn prepared_popup_cancel_only_dismisses_ui_and_refusal_preserves_the_slot() {
    use std::cell::Cell;
    use std::future::{poll_fn, Future, Ready};
    use std::sync::atomic::Ordering::Relaxed;
    use std::task::{Context, Poll, Waker};

    let tmp = TestDir::new("polaris-popup-prepared-");
    let runtime = rt(tmp.path());
    let probe = Arc::new(PopupCloseProbe::default());
    let mut session = RuntimePopupSession::new(probe.clone());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    let input = session
        .view()
        .unwrap()
        .action_receipt()
        .request(PopupAction::Update);
    *runtime.popup.lock().unwrap() = Some(session);
    let polls = Cell::new(0);
    let mut rechecking = std::pin::pin!(runtime.prepare_popup_intent(input, |_| {
        poll_fn(|_| {
            polls.set(polls.get() + 1);
            if polls.get() == 1 {
                Poll::Pending
            } else {
                Poll::Ready("finished")
            }
        })
    }));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(rechecking.as_mut().poll(&mut cx).is_pending());
    let progress = runtime
        .popup
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .view()
        .unwrap()
        .action_receipt();
    let cancel = progress.request(PopupAction::Cancel);
    let no_recheck =
        |_: &AcceptedPopupAction| -> Ready<()> { panic!("Cancel cannot use the recheck adapter") };

    probe.refuses_close.store(true, Relaxed);
    assert!(matches!(
        settle_prepared(runtime.prepare_popup_intent(cancel, no_recheck)),
        PreparedPopupIntent::Passive(Err(error)) if error == "fixture refused close"
    ));
    assert_eq!(
        runtime
            .popup
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .view()
            .unwrap()
            .action_receipt(),
        progress
    );
    assert_eq!(polls.get(), 1);

    probe.refuses_close.store(false, Relaxed);
    assert!(matches!(
        settle_prepared(
            runtime
                .prepare_popup_intent(cancel, |_| -> Ready<()> { panic!("Cancel cannot recheck") })
        ),
        PreparedPopupIntent::Passive(Ok(PassivePopupDismissal::Dismissed))
    ));
    assert!(runtime.popup.lock().unwrap().is_none());
    assert_eq!(probe.attempts.load(Relaxed), 2);
    let Poll::Ready(PreparedPopupIntent::Rechecked(_, operation, "finished")) =
        rechecking.as_mut().poll(&mut cx)
    else {
        panic!("Cancel must not cancel recheck work")
    };
    assert_eq!(polls.get(), 2);
    assert!(runtime
        .publish_popup_operation(operation, UpdatePopupState::no_update(None))
        .is_none());
}

#[cfg(desktop)]
#[test]
fn prepared_popup_terminal_receipt_cannot_close_a_replaced_generation() {
    use std::future::ready;
    use std::sync::atomic::Ordering::Relaxed;

    let tmp = TestDir::new("polaris-popup-prepared-");
    let runtime = rt(tmp.path());
    let original = Arc::new(PopupCloseProbe::default());
    let mut session = RuntimePopupSession::new(original.clone());
    let _ = session.seed(UpdatePopupState::remind("v2", "v1"));
    let input = session
        .view()
        .unwrap()
        .action_receipt()
        .request(PopupAction::Update);
    *runtime.popup.lock().unwrap() = Some(session);
    let PreparedPopupIntent::Rechecked(_, operation, ()) =
        settle_prepared(runtime.prepare_popup_intent(input, |_| ready(())))
    else {
        panic!("expected original owner")
    };
    let terminal = runtime
        .publish_popup_operation(operation, UpdatePopupState::no_update(None))
        .unwrap();

    let next = Arc::new(PopupCloseProbe::default());
    let mut replacement = RuntimePopupSession::new(next.clone());
    let _ = replacement.seed(UpdatePopupState::remind("v3", "v1"));
    let new_frame = replacement.view().unwrap().action_receipt();
    *runtime.popup.lock().unwrap() = Some(replacement);
    assert_eq!(runtime.dismiss_terminal_popup(terminal), Ok(false));
    assert_eq!(original.attempts.load(Relaxed), 0);
    assert_eq!(next.attempts.load(Relaxed), 0);
    assert_eq!(
        runtime
            .popup
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .view()
            .unwrap()
            .action_receipt(),
        new_frame
    );
}

#[test]
fn popup_replay_keeps_the_current_receipt_and_ignores_the_replaced_generation() {
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = TestDir::new("polaris-popup-replay-");
    let runtime = rt(tmp.path());
    let first = Arc::new(PopupCloseProbe::default());
    let mut prior = RuntimePopupSession::new(first.clone());
    let _ = prior.seed(UpdatePopupState::remind("v2", "v1"));
    let previous_generation = prior.generation();

    let second = Arc::new(PopupCloseProbe::default());
    let mut current = RuntimePopupSession::new(second.clone());
    let _ = current.seed(UpdatePopupState::remind("v3", "v1"));
    let generation = current.generation();
    assert_eq!(runtime.replay_popup(generation), None);
    let receipt = current.view().unwrap().action_receipt();

    *runtime.popup.lock().unwrap() = Some(prior);
    assert_eq!(runtime.replay_popup(previous_generation), Some(Ok(true)));
    *runtime.popup.lock().unwrap() = Some(current);
    assert_eq!(runtime.replay_popup(previous_generation), None);
    for _ in 0..2 {
        assert_eq!(runtime.replay_popup(generation), Some(Ok(true)));
    }
    assert_eq!(first.replayed.load(Relaxed), 1);
    assert_eq!(second.replayed.load(Relaxed), 2);
    let slot = runtime.popup.lock().unwrap();
    let current = slot.as_ref().unwrap();
    assert_eq!(current.view().unwrap().action_receipt(), receipt);
    assert_eq!(current.last_state().unwrap().version.as_deref(), Some("v3"));
}

#[test]
fn passive_close_revalidates_the_frame_and_preserves_the_owner_on_enqueue_failure() {
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = TestDir::new("polaris-popup-passive-");
    let runtime = rt(tmp.path());
    let retired = Arc::new(PopupCloseProbe::default());
    let mut prior = RuntimePopupSession::new(retired.clone());
    let _ = prior.seed(UpdatePopupState::remind("v2", "v1"));
    let stale = prior
        .view()
        .unwrap()
        .action_receipt()
        .request(PopupAction::Close);

    let probe = Arc::new(PopupCloseProbe::default());
    let mut session = RuntimePopupSession::new(probe.clone());
    let _ = session.seed(UpdatePopupState::remind("v3", "v1"));
    let receipt = session.view().unwrap().action_receipt();
    let close = receipt.request(PopupAction::Close);
    *runtime.popup.lock().unwrap() = Some(session);

    assert!(matches!(
        runtime.dismiss_passive_popup_input(stale),
        Some(Ok(PassivePopupDismissal::Rejected(_))),
    ));
    assert_eq!(probe.attempts.load(Relaxed), 0);
    probe.refuses_close.store(true, Relaxed);
    assert_eq!(
        runtime.dismiss_passive_popup_input(close),
        Some(Err("fixture refused close".to_owned())),
    );
    assert_eq!(
        runtime
            .popup
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .view()
            .unwrap()
            .action_receipt(),
        receipt,
    );

    probe.refuses_close.store(false, Relaxed);
    assert_eq!(
        runtime.dismiss_passive_popup_input(close),
        Some(Ok(PassivePopupDismissal::Dismissed)),
    );
    assert_eq!(retired.attempts.load(Relaxed), 0);
    assert_eq!(probe.attempts.load(Relaxed), 2);
    assert!(runtime.popup.lock().unwrap().is_none());
}

#[test]
fn updater_uses_observed_popup_presence_before_selecting_a_provider() {
    use polaris_updater::popup::{PopupPublication, PopupTransport, PopupWindowPresence};

    struct Presentation(Mutex<PopupWindowPresence>);

    impl PopupTransport for Presentation {
        fn window_presence(&self) -> PopupWindowPresence {
            *self.0.lock().unwrap()
        }

        fn send_state(&self, _: PopupPublication<'_>) -> Result<(), String> {
            Ok(())
        }
    }

    fn session(presence: PopupWindowPresence, state: UpdatePopupState) -> RuntimePopupSession {
        let mut session = RuntimePopupSession::new(Arc::new(Presentation(Mutex::new(presence))));
        let _ = session.seed(state);
        session
    }

    let tmp = TestDir::new("polaris-popup-open-owner-");
    let runtime = rt(tmp.path());
    let reads = || {
        runtime.popup.lock().unwrap().as_ref().map(|session| {
            (
                session.generation(),
                session.last_state().unwrap().version.clone(),
            )
        })
    };
    let state = || UpdatePopupState::remind("v3", "v1");

    for presence in [PopupWindowPresence::Unknown, PopupWindowPresence::Attached] {
        let existing = session(presence, UpdatePopupState::remind("v2", "v1"));
        let generation = existing.generation();
        *runtime.popup.lock().unwrap() = Some(existing);
        let reused = runtime.present_popup(state(), |_| panic!("no new window admitted"));
        if presence == PopupWindowPresence::Attached {
            assert_eq!(reused, Ok(()));
            assert_eq!(reads(), Some((generation, Some("v3".into()))));
        } else {
            assert!(reused.is_err());
            assert_eq!(reads(), Some((generation, Some("v2".into()))));
        }
    }

    let attached = Arc::new(Presentation(Mutex::new(PopupWindowPresence::Attached)));
    let mut existing = RuntimePopupSession::new(attached.clone());
    let _ = existing.seed(UpdatePopupState::remind("v2", "v1"));
    let previous = existing.generation();
    *runtime.popup.lock().unwrap() = Some(existing);
    runtime
        .present_popup(state(), |_| {
            panic!("no replacement before native destruction")
        })
        .unwrap();
    assert_eq!(reads(), Some((previous, Some("v3".into()))));
    *attached.0.lock().unwrap() = PopupWindowPresence::Destroyed;
    runtime
        .present_popup(state(), |state| {
            Ok(session(PopupWindowPresence::Attached, state))
        })
        .unwrap();
    let (generation, version) = reads().unwrap();
    assert_ne!(previous, generation);
    assert_eq!(version.as_deref(), Some("v3"));
    runtime
        .present_popup(state(), |_| panic!("new owner already attached"))
        .unwrap();
    assert_eq!(reads().unwrap().0, generation);

    *runtime.popup.lock().unwrap() = Some(session(PopupWindowPresence::Destroyed, state()));
    assert_eq!(
        runtime.present_popup(state(), |_| Err("provider refused to open".into())),
        Err("provider refused to open".into())
    );
    assert!(reads().is_none());

    #[cfg(desktop)]
    {
        use polaris_updater::popup::projection::PopupBody;

        let current = session(
            PopupWindowPresence::Attached,
            UpdatePopupState::remind("v2", "v1"),
        );
        let invitation = current.view().unwrap().action_receipt();
        let generation = current.generation();
        *runtime.popup.lock().unwrap() = Some(current);
        let operation = runtime.begin_popup_operation(invitation).unwrap();
        let presented = runtime
            .present_desktop_popup(state(), |_| panic!("an attached transfer owns its window"))
            .unwrap();
        assert_eq!(presented, generation);
        assert_eq!(reads(), Some((generation, Some("v2".into()))));
        runtime.publish_popup_operation(
            operation,
            UpdatePopupState::progress(31, Some(31), Some(100)),
        );
        assert!(runtime
            .read_popup_frame(Some(generation), |frame| {
                matches!(frame.body, PopupBody::Progress { percentage: 31, .. })
            })
            .unwrap());
    }
}

#[test]
fn bundled_core_version_uses_the_same_selected_build_as_http() {
    assert_eq!(
        bundled_core_version(),
        crate::runtime::core_version::selected_bundled_version()
    );
    assert!(!bundled_core_version().is_empty());
}

#[cfg(desktop)]
#[test]
fn startup_banner_is_session_only_and_respects_skips_from_the_popup() {
    let tmp = TestDir::new("polaris-updater-banner-");
    let r = rt(tmp.path());
    assert_eq!(r.startup_update(), None);
    r.custody
        .select(serde_json::json!({"version": "v1.2"}))
        .unwrap();
    r.offer_startup_update(false, "v1.2");
    r.dismiss_startup_update("v1.1");
    assert_eq!(r.startup_update(), Some((false, "v1.2".to_owned())));
    r.dismiss_startup_update("v1.2");
    assert_eq!(r.startup_update(), None);
    assert_eq!(shown_update_version(&r, false).as_deref(), Some("v1.2"));
    assert_eq!(shown_update_version(&r, true), None);
    assert_eq!(r.state().skipped_version, None);
    r.offer_startup_update(false, "v1.2");
    r.mutate_state(|s| s.skipped_version = Some("1.2".into()))
        .unwrap();
    assert_eq!(r.startup_update(), None);
    assert_eq!(shown_update_version(&r, false), None);
    r.custody
        .select(serde_json::json!({"version": "v1.3-beta.1"}))
        .unwrap();
    r.offer_startup_update(true, "v1.3-beta.1");
    assert_eq!(r.startup_update(), Some((true, "v1.3-beta.1".to_owned())));
    assert_eq!(rt(tmp.path()).startup_update(), None);
}

#[test]
fn state_file_roundtrip_is_atomic_and_survives_reload() {
    let tmp = TestDir::new("polaris-updater-runtime-test-");
    let r = rt(tmp.path());
    assert!(r.state().skipped_version.is_none());

    r.mutate_state(|s| s.skipped_version = Some("4.2.5".into()))
        .unwrap();
    assert_eq!(r.state().skipped_version.as_deref(), Some("4.2.5"));

    // 新实例重读磁盘 → 状态持久化生效。
    let r2 = rt(tmp.path());
    assert_eq!(r2.state().skipped_version.as_deref(), Some("4.2.5"));
    // 无 .tmp 残件。
    assert!(!tmp.path().join("update-state.json.tmp").exists());
}

#[test]
fn corrupt_state_file_degrades_to_empty_not_panic() {
    let tmp = TestDir::new("polaris-updater-runtime-test-");
    std::fs::write(tmp.path().join("update-state.json"), b"{not json").unwrap();
    // 损坏文件不得 panic（更新域瘫掉 ≠ App 起不来）。
    let r = rt(tmp.path());
    assert!(r.state().skipped_version.is_none());
    // 仍可正常写回（覆盖损坏文件）。
    r.mutate_state(|s| s.skipped_version = Some("1.0.0".into()))
        .unwrap();
    assert_eq!(
        rt(tmp.path()).state().skipped_version.as_deref(),
        Some("1.0.0")
    );
}

/// 旧版本写下的内核更新字段不得让状态文件读失败，写回后它们从盘上消失。
#[test]
fn legacy_core_update_fields_are_ignored_and_dropped_on_rewrite() {
    let tmp = TestDir::new("polaris-updater-runtime-test-");
    let path = tmp.path().join("update-state.json");
    std::fs::write(
        &path,
        br#"{"skippedVersion":"1.2.3","lastCheckAt":1,
            "staged":{"version":"1.13.0","dir":"/x/core-staged","stagedAt":"t"},
            "crossBandNotifiedVersion":"1.14.0",
            "pendingChangeNotice":{"previousVersion":"1.13.0","currentVersion":"1.14.0"}}"#,
    )
    .unwrap();
    let r = rt(tmp.path());
    assert_eq!(r.state().skipped_version.as_deref(), Some("1.2.3"));

    r.mutate_state(|s| s.skipped_version = Some("1.2.4".into()))
        .unwrap();
    let rewritten: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(rewritten, serde_json::json!({ "skippedVersion": "1.2.4" }));
}

#[test]
fn core_version_probe_without_binary_returns_no_version() {
    let tmp = TestDir::new("polaris-updater-runtime-test-");
    let r = rt(tmp.path());
    // 未注入核路径 = 探测必失败（本机不 spawn 真核，符合「真实安装核不在本机跑」纪律）。
    assert!(r.core_binary_path().is_none());

    assert_eq!(r.read_core_version_line(), "", "失败置空的读法必须返回空串");
}

/// 嵌入清单所选桌面发布合同的 sourceTree 由运行时访问器原样给出；无效选择与移动端不给。
#[test]
fn bundled_patch_set_comes_from_the_selected_release_contract() {
    let contract: serde_json::Value = serde_json::from_str(&crate::test_support::repo_file(
        "scripts/desktop-core/release-contract.json",
    ))
    .unwrap();
    let expected = contract["sourceTree"].as_str().unwrap();
    assert_eq!(
        bundled_core_patch_set_from_manifest(CORE_MANIFEST_JSON, false).as_deref(),
        Some(expected)
    );
    let tmp = TestDir::new("polaris-updater-runtime-test-");
    assert_eq!(rt(tmp.path()).bundled_core_patch_set(), Some(expected));
    assert_eq!(
        bundled_core_patch_set_from_manifest(CORE_MANIFEST_JSON, true),
        None
    );
    let mut invalid: serde_json::Value = serde_json::from_str(CORE_MANIFEST_JSON).unwrap();
    invalid["desktopRelease"]["contractSha256"] = serde_json::json!("f".repeat(64));
    assert_eq!(
        bundled_core_patch_set_from_manifest(&invalid.to_string(), false),
        None
    );
    assert_eq!(
        bundled_core_patch_set_from_manifest("{not json", false),
        None
    );
}

/// 升级目标与来源必须分开；意外版本变化不等于目标版本已运行。
#[test]
fn portable_handoff_status_uses_the_target_and_never_claims_same_version_completion() {
    let mut record = PendingPortableUpdate {
        archive: "Polaris_1.2.3_x64-win-Portable.zip".into(),
        program_dir: "dir".into(),
        from_version: "1.2.2".into(),
        target_version: Some("1.2.3".into()),
    };
    assert_eq!(
        record.handoff_status("1.2.2", true),
        Some(PortableHandoffStatus::AwaitingTargetVersion)
    );
    assert_eq!(
        record.handoff_status("1.2.3", true),
        None,
        "仅目标版本已运行时不恢复升级卡"
    );
    assert_eq!(
        record.handoff_status("1.2.4", true),
        Some(PortableHandoffStatus::CompletionUnverified)
    );
    assert_eq!(record.handoff_status("1.2.2", false), None);
    record.from_version = "1.2.3".into();
    assert_eq!(
        record.handoff_status("1.2.3", true),
        Some(PortableHandoffStatus::CompletionUnverified),
        "同版本修复：版本相同不证明未覆盖，也不证明完成"
    );
    let legacy: PendingPortableUpdate =
        serde_json::from_str(r#"{"archive":"old.zip","programDir":"dir","fromVersion":"1.2.2"}"#)
            .unwrap();
    assert_eq!(legacy.target_version, None);
    assert_eq!(
        legacy.handoff_status("1.2.3", true),
        Some(PortableHandoffStatus::CompletionUnverified)
    );
    record.target_version = None;
    assert_eq!(
        record.handoff_status("1.2.4", true),
        Some(PortableHandoffStatus::CompletionUnverified),
        "旧记录没有目标，不能仅凭版本不同假报已完成"
    );
}

/// 同版本已覆盖/未覆盖重启都不假报成功或未完成；沿显式重新检查清除提示，ZIP 保留。
#[test]
fn same_version_repair_reminder_can_be_explicitly_cleared_without_deleting_the_archive() {
    for replaced in [false, true] {
        let dir = TestDir::new("polaris-portable-handoff-status-");
        let archive = dir.join("Polaris_1.2.3_x64-win-Portable.zip");
        std::fs::write(&archive, b"retained zip bytes").unwrap();
        let program = dir.join("program");
        std::fs::create_dir(&program).unwrap();
        std::fs::write(
            program.join("polaris.exe"),
            if replaced {
                "replacement bytes"
            } else {
                "unreplaced bytes"
            },
        )
        .unwrap();
        let u = rt(&dir);
        u.mutate_state(|s| {
            s.pending_portable_update = Some(PendingPortableUpdate {
                archive: archive.to_string_lossy().into_owned(),
                program_dir: program.to_string_lossy().into_owned(),
                from_version: "1.2.3".into(),
                target_version: Some("1.2.3".into()),
            })
        })
        .unwrap();
        let reopened = rt(&dir);
        let record = reopened.state().pending_portable_update.unwrap();
        assert_eq!(
            record.handoff_status("1.2.3", archive.is_file()),
            Some(PortableHandoffStatus::CompletionUnverified)
        );
        reopened.clear_portable_handoff().unwrap();
        assert!(
            rt(&dir).state().pending_portable_update.is_none(),
            "显式清除必须持久化"
        );
        assert_eq!(std::fs::read(&archive).unwrap(), b"retained zip bytes");
    }
}

/// 写失败不能报告提示已清除，也不能仅清内存而让重启后旧提示重现。
#[test]
fn failed_portable_reminder_clear_keeps_memory_disk_and_archive() {
    let dir = TestDir::new("polaris-portable-clear-failure-");
    let archive = dir.join("Polaris_1.2.3_x64-win-Portable.zip");
    std::fs::write(&archive, b"retained zip bytes").unwrap();
    let u = rt(&dir);
    u.mutate_state(|s| {
        s.pending_portable_update = Some(PendingPortableUpdate {
            archive: archive.to_string_lossy().into_owned(),
            program_dir: dir.join("program").to_string_lossy().into_owned(),
            from_version: "1.2.3".into(),
            target_version: Some("1.2.3".into()),
        });
    })
    .unwrap();
    let before = u.state().pending_portable_update;
    let backup = dir.join("original-update-state.json");
    std::fs::rename(&u.state_path, &backup).unwrap();
    std::fs::create_dir(&u.state_path).unwrap();
    assert!(u.clear_portable_handoff().is_err());
    assert_eq!(u.state().pending_portable_update, before);
    std::fs::remove_dir(&u.state_path).unwrap();
    std::fs::rename(&backup, &u.state_path).unwrap();
    assert_eq!(rt(&dir).state().pending_portable_update, before);
    assert_eq!(std::fs::read(archive).unwrap(), b"retained zip bytes");
}

/// 留底随更新状态文件往返；老文件里没有这个字段时读成「没有」，写回也不凭空多出它。
#[test]
fn pending_portable_update_round_trips_through_the_state_file() {
    let mut state: UpdateStateFile = serde_json::from_str(r#"{"skippedVersion":"1.0.0"}"#).unwrap();
    assert_eq!(state.pending_portable_update, None);
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        serde_json::json!({ "skippedVersion": "1.0.0" })
    );
    state.pending_portable_update = Some(PendingPortableUpdate {
        archive: "a.zip".to_owned(),
        program_dir: "dir".to_owned(),
        from_version: "1.2.2".to_owned(),
        target_version: Some("1.2.3".to_owned()),
    });
    let written = serde_json::to_value(&state).unwrap();
    assert_eq!(
        written["pendingPortableUpdate"],
        serde_json::json!({ "archive": "a.zip", "programDir": "dir", "fromVersion": "1.2.2", "targetVersion": "1.2.3" })
    );
    let read_back: UpdateStateFile = serde_json::from_value(written).unwrap();
    assert_eq!(
        read_back.pending_portable_update,
        state.pending_portable_update
    );
}

#[test]
fn failed_state_publication_does_not_mutate_memory_or_disk() {
    let tmp = TestDir::new("polaris-updater-failed-publication-");
    let runtime = rt(tmp.path());
    runtime
        .mutate_state(|state| state.skipped_version = Some("1.2.3".into()))
        .unwrap();
    // Block the staging path without depending on permission behavior as root.
    std::fs::create_dir(tmp.path().join("update-state.json.tmp")).unwrap();
    assert!(runtime
        .mutate_state(|state| state.skipped_version = Some("9.9.9".into()))
        .is_err());
    assert_eq!(runtime.state().skipped_version.as_deref(), Some("1.2.3"));
    assert_eq!(
        rt(tmp.path()).state().skipped_version.as_deref(),
        Some("1.2.3")
    );
}
