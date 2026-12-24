use super::*;
fn target(id: &str) -> AndroidExactTarget {
    AndroidExactTarget {
        run_id: id.into(),
        birth_nonce: format!("birth-{id}"),
    }
}
fn event(id: &str, state: TerminalState) -> TerminalEvent {
    let t = target(id);
    TerminalEvent {
        run_id: t.run_id,
        birth_nonce: t.birth_nonce,
        state,
    }
}
#[test]
fn revoke_before_ack_cannot_resurrect_connected() {
    let mut s = Observation::default();
    s.begin("a");
    assert!(!s.observe(event("a", TerminalState::Unavailable)));
    assert!(s.confirm(target("a")));
    assert!(!s.running());
    assert_eq!(
        s.current.as_ref().unwrap().terminal,
        Some(TerminalState::Unavailable)
    );
    assert!(s.observe(event("a", TerminalState::Closed)));
    assert_eq!(
        s.current.as_ref().unwrap().terminal,
        Some(TerminalState::Closed)
    );
}
#[test]
fn old_event_and_late_stop_ack_cannot_clear_successor() {
    let mut s = Observation::default();
    s.begin("a");
    assert!(s.confirm(target("a")));
    let old = s.target();
    s.begin("b");
    assert!(s.confirm(target("b")));
    assert!(!s.observe(event("a", TerminalState::Closed)));
    s.clear_exact(old.as_ref());
    assert!(s.running());
    assert_eq!(s.target(), Some(target("b")));
    let mut wrong = event("b", TerminalState::Closed);
    wrong.birth_nonce = "foreign".into();
    assert!(!s.observe(wrong));
    assert!(s.running());
    let hint = serde_json::from_str::<LifecycleEvent>(r#""systemStartChanged""#).unwrap();
    assert!(matches!(
        hint,
        LifecycleEvent::SystemStatus(SystemStatusEvent::SystemStartChanged)
    ));
    assert!(matches!(
        serde_json::from_str(r#"{"setRouting":"global"}"#).unwrap(),
        LifecycleEvent::SystemStatus(SystemStatusEvent::SetRouting(
            polaris_config_engine::user_config::ProxyMode::Global
        ))
    ));
    assert!(serde_json::from_str::<LifecycleEvent>("{}").is_err());
    let terminal = serde_json::from_str::<LifecycleEvent>(
        r#"{"runId":"b","birthNonce":"birth-b","state":"closed"}"#,
    )
    .unwrap();
    let LifecycleEvent::Terminal(terminal) = terminal else {
        panic!("exact terminal is a separate frame")
    };
    assert!(s.observe(terminal));
    assert!(!s.running());
}
#[test]
fn rejected_start_does_not_clear_current_and_closed_never_downgrades() {
    let mut s = Observation::default();
    s.begin("a");
    assert!(s.confirm(target("a")));
    s.begin("b");
    s.abort("b");
    assert!(s.running());
    assert!(s.observe(event("a", TerminalState::Unavailable)));
    assert!(!s.observe(event("a", TerminalState::Unavailable)));
    assert!(s.observe(event("a", TerminalState::Closed)));
    assert!(!s.observe(event("a", TerminalState::Unavailable)));
    assert!(!s.running());
    assert_eq!(
        s.current.as_ref().unwrap().terminal,
        Some(TerminalState::Closed)
    );
}

#[test]
fn routing_and_system_effects_do_not_change_the_observed_attempt() {
    let state = Mutex::new(Observation::default());
    state.lock().unwrap().begin("a");
    assert!(state.lock().unwrap().confirm(target("a")));

    assert_eq!(
        event_effect(r#""systemStartChanged""#, &state),
        LifecycleEffect::FollowSystemAndInvalidate
    );
    for (wire, mode) in [
        (r#"{"setRouting":"global"}"#, ProxyMode::Global),
        (r#"{"setRouting":"smart"}"#, ProxyMode::Smart),
        (r#"{"setRouting":"direct"}"#, ProxyMode::Direct),
    ] {
        assert_eq!(
            event_effect(wire, &state),
            LifecycleEffect::SetRouting(mode)
        );
    }
    for unknown in [
        r#""anotherEvent""#,
        r#"{"setRouting":"unrecognized"}"#,
        r#"{"runId":"a","state":"closed"}"#,
    ] {
        assert_eq!(event_effect(unknown, &state), LifecycleEffect::Ignore);
    }

    let observed = state
        .try_lock()
        .expect("receiver releases the ledger before effects");
    assert_eq!(observed.target(), Some(target("a")));
    assert!(observed.running());
}

#[test]
fn only_exact_new_terminal_transition_requests_host_follow() {
    let state = Mutex::new(Observation::default());
    state.lock().unwrap().begin("a");
    assert!(state.lock().unwrap().confirm(target("a")));

    let stale = r#"{"runId":"a","birthNonce":"wrong","state":"closed"}"#;
    assert_eq!(event_effect(stale, &state), LifecycleEffect::Ignore);
    let unavailable = r#"{"runId":"a","birthNonce":"birth-a","state":"unavailable"}"#;
    assert_eq!(
        event_effect(unavailable, &state),
        LifecycleEffect::FollowSystemAndInvalidate
    );
    assert_eq!(event_effect(unavailable, &state), LifecycleEffect::Ignore);
    let closed = r#"{"runId":"a","birthNonce":"birth-a","state":"closed"}"#;
    assert_eq!(
        event_effect(closed, &state),
        LifecycleEffect::FollowSystemAndInvalidate
    );
    assert_eq!(event_effect(unavailable, &state), LifecycleEffect::Ignore);
    assert!(!state.lock().unwrap().running());
}
