use super::*;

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
    assert!(life.claim_reveal(user));
    assert!(!life.claim_reveal(user));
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
        .filter(|&&receipt| life.claim_reveal(receipt))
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
    assert!(!life.claim_reveal(old));
    assert!(!life.cancel_reveal(old));
    assert!(life.claim_reveal(fresh));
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
            assert!(life.claim_reveal(queued));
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
    assert!(!life.claim_reveal(failed));
    let retry = warm_click(&mut life);
    assert_ne!(failed, retry);
    assert!(life.claim_reveal(retry));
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
    assert!(!life.claim_reveal(old));

    life.build_finished(next, false);
    assert_eq!(life.mark_ready(next), None);
    let replacement = cold_click(&mut life);
    assert_ne!(next, replacement);
    assert_eq!(life.mark_ready(next), None);
    let current = life.mark_ready(replacement).unwrap();
    assert!(life.claim_reveal(current));
}
