use super::{Duration, Instant, State};

#[test]
fn requires_two_activations_and_rejects_duplicates_while_running() {
    let mut state = State::default();
    let now = Instant::now();
    assert!(!state.confirm(now));
    assert!(!state.busy);
    assert!(state.confirm(now + Duration::from_millis(2599)));
    assert!(state.busy);
    assert!(!state.confirm(now + Duration::from_millis(2600)));
}

#[test]
fn confirmation_expires_and_a_disarmed_view_must_start_over() {
    let mut state = State::default();
    let now = Instant::now();
    assert!(!state.confirm(now));
    assert!(!state.confirm(now + Duration::from_millis(2600)));
    state.armed_until = None;
    assert!(!state.confirm(now + Duration::from_millis(2601)));
    assert!(state.confirm(now + Duration::from_millis(2602)));
}
