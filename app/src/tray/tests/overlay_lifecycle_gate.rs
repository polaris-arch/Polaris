//! Native tray presentation and main-window read ownership.

use crate::test_support::crate_code;

#[test]
fn native_tray_reseeds_before_show_and_retires_hidden_reads_before_reuse() {
    use crate::commands::guard_scan::{impl_method_body, top_level_fn_body};
    let tray = crate_code("slint_extras/tray.rs");
    let toggle = impl_method_body(&tray, "    pub(crate) fn toggle(");
    let open = toggle.split_whitespace().collect::<String>();
    let initialize = open.find("window.invoke_reset_menu()").unwrap();
    let seed = open.find("window.set_frame(frame(&runtime").unwrap();
    let show = open.find("window.show().map_err(").unwrap();
    assert!(initialize < seed && seed < show);
    assert!(toggle.contains("WindowEvent::Focused(false)"));
    assert!(toggle.contains("window.on_dismiss(dismiss)"));

    let dismiss = top_level_fn_body(&tray, "fn dismiss(");
    let retire = dismiss.find("open.live.store(false,").unwrap();
    let stop = dismiss
        .find("open.nodes.borrow_mut().stop_reading()")
        .unwrap();
    let hide = dismiss.find("open.window.hide()").unwrap();
    let park = dismiss.find("Some(ParkedTray {").unwrap();
    assert!(retire < stop && stop < hide && hide < park);
    assert!(tray.contains(r#"config["keepTrayMenuWarm"]"#));
    assert!(!tray.contains("autoLightweightMode"));
}

#[test]
fn automatic_lightweight_uses_the_current_visibility_preference_and_tray() {
    use crate::commands::guard_scan::impl_method_body;
    let host = crate_code("slint_host/desktop.rs");
    let mount = impl_method_body(&host, "    fn mount(");
    assert!(mount.contains(".start(TimerMode::Repeated, LIGHTWEIGHT_TICK,"));
    assert!(mount.contains("windows.on_idle_tick()"));

    let tick = impl_method_body(&host, "    fn on_idle_tick(");
    let enabled = tick
        .find(r#"config["autoLightweightMode"].as_bool() == Some(true)"#)
        .unwrap();
    let hidden = tick
        .find("!window.is_visible() || window.is_minimized()")
        .unwrap();
    let eligible = tick
        .find("delay.advance(enabled && hidden && self.extras.tray_available())")
        .unwrap();
    let release = tick.find("self.release_main(true)").unwrap();
    assert!(enabled < hidden && hidden < eligible && eligible < release);
}

#[test]
fn released_native_main_window_drops_its_connection_lease_and_log_reader() {
    use crate::commands::guard_scan::impl_method_body;

    let host = crate_code("slint_host/desktop.rs");
    assert!(host.contains("_binding: super::view::ApplicationBinding"));
    let release = impl_method_body(&host, "    fn release_main(");
    let take = release.find("self.mounted.borrow_mut().take()").unwrap();
    let drop = release.find("drop(mounted)").unwrap();
    assert!(take < drop);

    let view = crate_code("slint_host/view.rs");
    assert!(view.contains("_view: Rc<View>"));
    assert!(view.contains("activity: RefCell<ActivityView>"));
    let activity = crate_code("slint_host/activity.rs");
    assert!(activity.contains("activity: Option<ActivityLease>"));
    assert!(activity.contains("capture: log_capture::LogCapture"));
    let refresh = impl_method_body(&activity, "    pub(crate) fn refresh(");
    let (_, transition) = refresh.split_once("if active_page != self.page {").unwrap();
    let (before_hide, _) = transition
        .split_once("let Some(page) = active_page else")
        .unwrap();
    assert!(before_hide.contains("self.park_reads()"));

    let park = impl_method_body(&activity, "    pub(super) fn park_reads(");
    assert!(park.contains("self.activity.take()"));
    assert!(park.contains("self.capture = Default::default()"));
}

/// W18: queue window release after the close-event callback has returned.
#[test]
fn lightweight_transition_is_deferred_out_of_close_frame() {
    use crate::commands::guard_scan::{impl_method_body, top_level_fn_body};

    let host = crate_code("slint_host/desktop.rs");
    let close = impl_method_body(&host, "    fn request_close(");
    let queued = close.find("queue_lightweight(window)").unwrap();
    let defer = close.find("CloseRequestResponse::KeepWindowShown").unwrap();
    assert!(queued < defer && !close.contains("self.release_main("));

    let queue = top_level_fn_body(&host, "fn queue_lightweight(");
    let dispatch = queue.find("slint::invoke_from_event_loop(move ||").unwrap();
    let upgrade = queue.find("window.upgrade()").unwrap();
    let release = queue.find("windows.release_presented(shown)").unwrap();
    assert!(dispatch < upgrade && upgrade < release);

    let presented = impl_method_body(&host, "    fn release_presented(");
    let same_window = presented
        .find("std::ptr::eq(mounted.ui.window(), shown.window())")
        .unwrap();
    let release = presented.find("self.release_main(true)").unwrap();
    assert!(same_window < release);

    let release = impl_method_body(&host, "    fn release_main(");
    let eligible = release
        .find("!self.extras.tray_available() || self.product.cleanup.is_committed()")
        .unwrap();
    let take = release.find("self.mounted.borrow_mut().take()").unwrap();
    let flush = release.find("mounted.geometry.flush()").unwrap();
    let drop = release.find("drop(mounted)").unwrap();
    assert!(eligible < take && take < flush && flush < drop);
}

#[test]
fn manual_lightweight_uses_the_same_deferred_release_as_window_close() {
    let host = crate_code("slint_host/desktop.rs");
    let setup = crate::commands::guard_scan::top_level_fn_body(&host, "fn install_extras(");
    let action = setup
        .split_once("MenuAction::EnterLightweight =>")
        .unwrap()
        .1
        .split_once("MenuAction::Lock =>")
        .unwrap()
        .0;
    assert!(action.contains("manual_target.lock()"));
    assert_eq!(action.matches("queue_lightweight(window)").count(), 1);
    assert!(!action.contains("release_main("));
}
