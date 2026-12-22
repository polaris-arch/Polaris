use super::*;

#[test]
fn captured_web_fixtures_match_the_masked_projection() {
    let fixtures: Vec<(String, String)> = serde_json::from_str(include_str!(
        "../../../../ui/src/domain/fixtures/log-presentation.json"
    ))
    .unwrap();
    assert!(fixtures.len() >= 40);
    for (line, expected) in fixtures {
        for flags in [
            (Some(true), Some(false)),
            (Some(true), Some(true)),
            (Some(false), Some(true)),
            (Some(true), None),
        ] {
            let policy = LogMaskPolicy::from_host_flags(flags.0, flags.1);
            let text = project_masked_log_text(&line, policy).expect("masked presentation");
            assert_eq!(text.as_str(), expected, "synthetic fixture: {line}");
        }
    }
}

#[test]
fn no_active_or_masked_receipt_returns_no_text() {
    for (locked, always_mask) in [
        (None, None),
        (None, Some(false)),
        (None, Some(true)),
        (Some(false), Some(false)),
        (Some(false), None),
    ] {
        let policy = LogMaskPolicy::from_host_flags(locked, always_mask);
        assert!(project_masked_log_text("target example.test", policy).is_none());
    }
}

#[test]
fn real_credential_redaction_precedes_the_address_projection() {
    let text = project_masked_log_text(
        "authorization: Bearer inert-secret\npeer [2001:db8::1] via example.test",
        LogMaskPolicy::Locked,
    )
    .unwrap();
    assert!(!text.as_str().contains("inert-secret"));
    assert!(text.as_str().contains("peer [•••] via •••"));
}

#[test]
fn oversized_input_is_denied_and_full_budget_keeps_parity() {
    let tail = "::1";
    let message = ":".repeat(MAX_INPUT_BYTES - tail.len()) + tail;
    let text = project_masked_log_text(&message, LogMaskPolicy::Locked).unwrap();
    assert_eq!(text.as_str(), ":".repeat(MAX_INPUT_BYTES - 3) + "•••");
    assert!(project_masked_log_text(&(message + "a"), LogMaskPolicy::Locked).is_none());
    assert!(
        project_masked_log_text(
            &"片".repeat(MAX_INPUT_BYTES / 3 + 1),
            LogMaskPolicy::AlwaysMask
        )
        .is_none()
    );
}
