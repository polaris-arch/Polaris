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
    invalidate_receipt(&mut state, &mut cursor, true);
    let while_dashboard_visible = state.view_since_at(&mut cursor, 1200).unwrap();
    assert_eq!(while_dashboard_visible.upload_text, previous.upload_text);
    assert_eq!(while_dashboard_visible.upload_path, previous.upload_path);

    invalidate_receipt(&mut state, &mut cursor, false);
    let reopened = state.view_since_at(&mut cursor, 1200).unwrap();
    assert_eq!(reopened.upload_text, "—");
    assert_eq!(reopened.download_text, "—");
    assert_eq!(reopened.upload_path, previous.upload_path);
}

#[test]
fn wake_gate_waits_for_binding_and_coalesces_before_dispatch() {
    let gate = WakeGate::default();
    assert!(!gate.reserve());
    gate.mark();
    gate.mark();
    // These marks did not post anything before a caller acquired the slot.
    assert!(gate.reserve());
    assert!(!gate.reserve());
    gate.mark();
    assert!(!gate.reserve());
    assert!(gate.dispatched());
    assert!(!gate.dispatched());
    assert!(!gate.reserve());
}

#[test]
fn a_rejected_wake_unreserves_without_losing_new_demand() {
    let gate = WakeGate::default();
    gate.mark();
    assert!(gate.reserve());
    gate.mark();
    assert!(gate.rejected());
    assert!(gate.reserve());
    assert!(!gate.rejected()); // no newer demand; a bounded caller stops here
    gate.mark();
    assert!(gate.reserve()); // a later eligible wake can retry
    assert!(gate.dispatched());
    assert!(!gate.reserve());
}

#[test]
fn work_accepted_during_ui_dispatch_can_post_the_next_turn() {
    let gate = WakeGate::default();
    gate.mark();
    assert!(gate.reserve());
    assert!(gate.dispatched()); // releases the slot before draining the inbox
    gate.mark();
    assert!(gate.reserve());
    assert!(gate.dispatched());
}

#[test]
fn closed_wake_cannot_be_rearmed_by_a_queued_delivery_or_failure() {
    let gate = WakeGate::default();
    gate.mark();
    assert!(gate.reserve());
    gate.close();
    assert!(!gate.dispatched());
    assert!(!gate.rejected());
    gate.mark();
    assert!(!gate.reserve());
}
