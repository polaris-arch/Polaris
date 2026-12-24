use super::{
    LightweightDelay, LightweightRelease, LIGHTWEIGHT_RECLAIM_SECS, LIGHTWEIGHT_TICK,
    LIGHTWEIGHT_TICKS,
};

#[test]
fn direct_reveal_queues_presentation_for_hidden_or_minimized_main_windows() {
    use crate::{commands::guard_scan::impl_method_body, test_support::crate_code};

    let source = crate_code("slint_host/desktop.rs");
    let reveal = impl_method_body(&source, "    fn reveal(");
    let guard = reveal.find("self.product.cleanup.is_committed()").unwrap();
    let reset = reveal
        .find("self.delay.set(LightweightDelay::default())")
        .unwrap();
    let hidden = reveal
        .find("(!ui.window().is_visible() || ui.window().is_minimized())")
        .unwrap();
    let inbox = reveal.find("!self.product.recall.inbox.offer()").unwrap();
    let wake = reveal.find("self.product.recall.wake.request()").unwrap();
    assert!(guard < reset && reset < hidden && hidden < inbox && inbox < wake);
}

#[test]
fn automatic_helper_recovery_preserves_active_editors() {
    use crate::{
        commands::guard_scan::{impl_method_body, top_level_fn_body},
        test_support::crate_code,
    };

    let source = crate_code("slint_host/desktop.rs");
    let reveal = impl_method_body(&source, "    fn reveal(");
    let protect = reveal
        .find("*target != TrayMainTarget::HelperRecovery || !has_active_editor(&ui)")
        .unwrap();
    let wake = reveal.find("self.product.recall.wake.request()").unwrap();
    for route in [
        "ui.invoke_open_helper_settings()",
        "ui.invoke_open_tray_page(ApplicationPage::Nodes)",
        "ui.invoke_open_tray_page(ApplicationPage::Settings)",
    ] {
        let navigate = reveal.find(route).unwrap();
        assert!(protect < navigate && navigate < wake);
    }
    let editors = top_level_fn_body(&source, "fn has_active_editor(");
    for read in [
        "get_node_editor_model().open",
        "get_mesh_editor_open()",
        "get_subscription_editor_open()",
        "get_routing_rule_draft().open",
        "get_routing_entity_draft().open",
        "get_routing_picker().ticket.is_empty()",
        "get_network_settings_open()",
        "get_backup_settings_open()",
        "get_pending_model().open",
    ] {
        assert!(editors.contains(read));
    }
}

#[test]
fn desktop_lightweight_waits_ten_minutes_of_eligible_ticks() {
    let mut delay = LightweightDelay::default();
    assert_eq!(LIGHTWEIGHT_RECLAIM_SECS, 600);
    assert_eq!(LIGHTWEIGHT_TICK.as_secs(), 30);
    assert_eq!(
        u64::from(LIGHTWEIGHT_TICKS) * LIGHTWEIGHT_TICK.as_secs(),
        600
    );
    for tick in 1..=LIGHTWEIGHT_TICKS {
        assert_eq!(delay.advance(true), tick == LIGHTWEIGHT_TICKS);
    }
}

#[test]
fn desktop_lightweight_resets_when_eligibility_is_lost() {
    let mut delay = LightweightDelay::default();
    for _ in 1..LIGHTWEIGHT_TICKS {
        assert!(!delay.advance(true));
    }
    assert!(!delay.advance(false));
    assert!(!delay.advance(false));
    for tick in 1..=LIGHTWEIGHT_TICKS {
        assert_eq!(delay.advance(true), tick == LIGHTWEIGHT_TICKS);
    }
}

#[test]
fn reveal_cancels_the_queued_release_but_a_later_close_still_releases() {
    let release = LightweightRelease::default();
    let first_close = release.queue();
    assert!(first_close.upgrade().is_some());

    release.cancel();
    assert!(first_close.upgrade().is_none());

    let second_close = release.queue();
    assert!(first_close.upgrade().is_none());
    assert!(second_close.upgrade().is_some());
}
