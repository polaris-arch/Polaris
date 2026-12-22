use super::*;
use polaris_application_ui::{CorePhase, CoreRun, ExitLabel, RateSample};

#[test]
fn recall_waits_for_the_first_usable_tick_but_attaches_once() {
    let pending = RecallAttachment::default();
    assert!(pending.begin_show());
    assert!(!pending.begin_show());
    assert!(!pending.take_visible(|| panic!("show has not succeeded")));
    pending.finish_show(true);
    for _ in 0..3 {
        assert!(pending.is_waiting());
        assert!(!pending.take_visible(|| false));
        assert!(!pending.begin_show());
    }
    assert!(pending.take_visible(|| true));
    assert!(!pending.take_visible(|| panic!("the attach attempt was already consumed")));
    assert!(pending.begin_show());
}

#[test]
fn close_or_failed_show_cannot_rearm_an_older_recall() {
    let pending = RecallAttachment::default();
    assert!(pending.begin_show());
    pending.reset();
    pending.finish_show(true);
    assert!(!pending.is_waiting());
    assert!(!pending.take_visible(|| panic!("close invalidated the old show")));

    assert!(pending.begin_show());
    pending.finish_show(false);
    assert!(!pending.is_waiting());
    assert!(pending.begin_show());
    pending.finish_show(true);
    pending.reset();
    assert!(!pending.take_visible(|| panic!("the pending receipt was cancelled")));
}

#[test]
fn closing_invalidates_captions_but_keeps_observed_history() {
    // Pure projection fixture: no Core is started and this is not a transport
    // or real-traffic result.
    let mut state = HomeApplicationState::default();
    state.observe_core_status(
        CorePhase::Running(CoreRun {
            generation: 1,
            pid: 1,
            started_at: 0,
        }),
        ExitLabel::Direct,
        false,
    );
    for (at, rate) in [(1000, 10), (1200, 20)] {
        state.observe_rates(RateSample {
            generation: 1,
            observed_at_ms: at,
            measured: Some((rate, rate)),
        });
    }
    let mut cursor = HomeViewCursor::default();
    let previous = state.view_since_at(&mut cursor, 1200).unwrap();
    assert_eq!(previous.upload_text, "20 B/s");
    assert!(!previous.upload_path.is_empty());
    invalidate_receipt(&mut state, &mut cursor);
    let reopened = state.view_since_at(&mut cursor, 1200).unwrap();
    assert_eq!(reopened.upload_text, "—");
    assert_eq!(reopened.download_text, "—");
    assert_eq!(reopened.upload_path, previous.upload_path);
}
