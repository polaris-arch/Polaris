use super::*;

#[test]
fn tray_click_prefers_dismiss_without_sampling_the_hidden_clock() {
    assert_eq!(
        OverlayClick::classify(true, || panic!("visible clicks do not read the hidden clock")),
        OverlayClick::DismissVisible
    );
}

#[test]
fn hidden_click_only_suppresses_reopen_strictly_before_300_ms() {
    let threshold = Duration::from_millis(300);
    for (elapsed, expected) in [
        (None, OverlayClick::RequestOpen),
        (Some(Duration::ZERO), OverlayClick::SuppressReopen),
        (
            Some(threshold - Duration::from_nanos(1)),
            OverlayClick::SuppressReopen,
        ),
        (Some(threshold), OverlayClick::RequestOpen),
        (
            Some(threshold + Duration::from_nanos(1)),
            OverlayClick::RequestOpen,
        ),
    ] {
        assert_eq!(OverlayClick::classify(false, || elapsed), expected);
    }
}

fn cold_click(lifecycle: &mut OverlayLifecycle) -> u64 {
    let OverlayOpenAction::QueueBuild { generation } = lifecycle.request_open(false) else {
        panic!("cold click must queue a single generation");
    };
    generation
}

fn warm_click(lifecycle: &mut OverlayLifecycle) -> OverlayReveal {
    let OverlayOpenAction::ShowNow { receipt } = lifecycle.request_open(true) else {
        panic!("warm click must yield one reveal permit");
    };
    receipt
}

#[test]
fn warm_background_ready_does_not_show_and_first_click_claims_once() {
    let mut life = OverlayLifecycle::default();
    let generation = life.request_prewarm(false).unwrap();
    assert!(life.building());
    assert!(life.build_is_current(generation));
    assert_eq!(life.request_prewarm(false), None);
    life.build_finished(generation, true);
    assert!(!life.building());
    assert!(life.waiting_for_renderer(generation));
    assert_eq!(life.mark_ready(generation), None);
    assert_eq!(life.mark_ready(generation), None);
    assert!(!life.waiting_for_renderer(generation));

    let user = warm_click(&mut life);
    assert_eq!(life.mark_ready(generation), None);
    assert_eq!(life.request_open(true), OverlayOpenAction::AwaitReady);
    assert!(life.claim_reveal(user).is_some());
    assert!(life.claim_reveal(user).is_none());
    assert_eq!(life.mark_ready(generation), None);
}

#[test]
fn duplicate_cold_ready_and_click_cannot_duplicate_a_physical_reveal() {
    let mut life = OverlayLifecycle::default();
    let generation = cold_click(&mut life);
    assert_eq!(life.request_open(false), OverlayOpenAction::AwaitReady);
    life.build_finished(generation, true);

    let sends = (0..5)
        .filter_map(|_| life.mark_ready(generation))
        .collect::<Vec<_>>();
    assert_eq!(sends.len(), 1);
    assert_eq!(life.request_open(true), OverlayOpenAction::AwaitReady);
    let delivered = sends
        .iter()
        .chain(&sends) // simulate the same scheduled callback arriving twice
        .filter(|&&receipt| life.claim_reveal(receipt).is_some())
        .count();
    assert_eq!(delivered, 1);
}

#[test]
fn old_callback_cannot_consume_same_warm_windows_new_user_open() {
    let mut life = OverlayLifecycle::default();
    let generation = cold_click(&mut life);
    let old = life.mark_ready(generation).unwrap();
    life.dismiss(false, true);
    let fresh = warm_click(&mut life);
    assert_eq!(old.generation, fresh.generation);
    assert_ne!(old.request, fresh.request);
    assert!(life.claim_reveal(old).is_none());
    assert!(!life.cancel_reveal(old));
    assert!(life.claim_reveal(fresh).is_some());
}

#[test]
fn cold_blur_keeps_pending_and_visible_blur_or_explicit_hide_revokes() {
    for (visible, explicit, gets_reveal) in [
        (false, false, true),
        (false, true, false),
        (true, false, false),
    ] {
        let mut life = OverlayLifecycle::default();
        let generation = cold_click(&mut life);
        life.dismiss(visible, explicit);
        let queued = life.mark_ready(generation);
        assert_eq!(queued.is_some(), gets_reveal);
        if let Some(queued) = queued {
            assert!(life.claim_reveal(queued).is_some());
        }
    }
}

#[test]
fn failed_delivery_revokes_only_its_permit_and_allows_redelivery_on_new_click() {
    let mut life = OverlayLifecycle::default();
    let generation = cold_click(&mut life);
    let failed = life.mark_ready(generation).unwrap();
    assert!(life.cancel_reveal(failed));
    assert!(!life.cancel_reveal(failed));
    assert!(life.claim_reveal(failed).is_none());
    let retry = warm_click(&mut life);
    assert_ne!(failed, retry);
    assert!(life.claim_reveal(retry).is_some());
}

#[test]
fn old_ready_and_permit_cannot_cross_destruction_or_failed_cold_build() {
    let mut life = OverlayLifecycle::default();
    let generation = cold_click(&mut life);
    let old = life.mark_ready(generation).unwrap();
    life.reset();
    let next = cold_click(&mut life);
    assert_ne!(generation, next);
    assert!(!life.build_is_current(generation));
    assert_eq!(life.mark_ready(generation), None);
    assert!(life.claim_reveal(old).is_none());

    life.build_finished(next, false);
    assert_eq!(life.mark_ready(next), None);
    let replacement = cold_click(&mut life);
    assert_ne!(next, replacement);
    assert_eq!(life.mark_ready(next), None);
    let current = life.mark_ready(replacement).unwrap();
    assert!(life.claim_reveal(current).is_some());
}

#[derive(Debug, PartialEq, Eq)]
enum PresenterEffect {
    Place,
    Show,
    Layout(OverlayLayoutUpdate),
    TakeInput,
}

#[derive(Default)]
struct RecordedPresenter {
    effects: Vec<PresenterEffect>,
    fail_show: bool,
}

impl OverlayPresenter for RecordedPresenter {
    type ShowError = ();

    fn place_against_anchor(&mut self) {
        self.effects.push(PresenterEffect::Place);
    }

    fn show_overlay(&mut self) -> Result<(), Self::ShowError> {
        self.effects.push(PresenterEffect::Show);
        if self.fail_show {
            Err(())
        } else {
            Ok(())
        }
    }

    fn refresh_overlay_layout(&mut self, update: OverlayLayoutUpdate) {
        self.effects.push(PresenterEffect::Layout(update));
    }

    fn take_overlay_input(&mut self) {
        self.effects.push(PresenterEffect::TakeInput);
    }
}

#[test]
fn claimed_cold_reveal_runs_the_visible_overlay_sequence_once() {
    let mut life = OverlayLifecycle::default();
    let OverlayOpenAction::QueueBuild { generation } = life.request_open(false) else {
        panic!("cold build");
    };
    life.build_finished(generation, true);
    let receipt = life.mark_ready(generation).unwrap();
    let mut presenter = RecordedPresenter::default();
    assert_eq!(
        life.claim_reveal(receipt).unwrap().present(&mut presenter),
        Ok(())
    );
    use PresenterEffect::*;
    assert_eq!(
        presenter.effects,
        [Place, Show, Place, Layout(OverlayLayoutUpdate::Shown), TakeInput]
    );
    assert!(life.claim_reveal(receipt).is_none());
}

#[test]
fn failed_warm_show_does_not_measure_or_take_input_and_user_can_retry() {
    let mut life = OverlayLifecycle::default();
    let generation = life.request_prewarm(false).unwrap();
    life.build_finished(generation, true);
    assert!(life.mark_ready(generation).is_none());
    let OverlayOpenAction::ShowNow { receipt } = life.request_open(true) else {
        panic!("warm reveal");
    };
    let mut presenter = RecordedPresenter {
        fail_show: true,
        ..Default::default()
    };
    assert_eq!(
        life.claim_reveal(receipt).unwrap().present(&mut presenter),
        Err(())
    );
    assert_eq!(
        presenter.effects,
        [PresenterEffect::Place, PresenterEffect::Show]
    );
    assert!(life.claim_reveal(receipt).is_none());
    let OverlayOpenAction::ShowNow { receipt: retry } = life.request_open(true) else {
        panic!("explicit retry");
    };
    assert_ne!(receipt, retry);
    assert!(life.claim_reveal(retry).is_some());
}
