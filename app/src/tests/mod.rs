use crate::test_support::crate_code;

/// Native resize and focus feed window geometry; maximized bounds must never
/// replace the last normal geometry saved for the next launch.
#[test]
fn main_window_native_maximize_keeps_normal_geometry() {
    let geometry = crate_code("slint_host/desktop_settings/geometry.rs");
    let event =
        crate::commands::guard_scan::impl_method_body(&geometry, "    pub(crate) fn on_event(");
    assert!(event.contains("WindowEvent::Resized(_)"));
    let ignore_maximized = event.find("window.is_maximized()").unwrap();
    let save = event.find("self.pending.set(").unwrap();
    assert!(ignore_maximized < save);
    let privacy_binding = crate_code("slint_host/privacy.rs");
    assert!(privacy_binding.contains("ui.window().on_winit_window_event("));
    assert!(privacy_binding.contains("geometry.on_event(&ui, event)"));
}

#[cfg(all(desktop, not(target_os = "macos")))]
#[test]
fn tray_prefers_system_theme_over_application_theme() {
    let source = crate_code("slint_extras/tray_system.rs");
    let visual =
        crate::commands::guard_scan::impl_method_body(&source, "    fn read(host: &TrayHost)");
    assert!(visual.contains("let (lang, _dark) = (host.appearance)()"));
    assert!(visual.contains("crate::system_dark_bg().unwrap_or(_dark)"));
}

#[cfg(target_os = "windows")]
#[test]
fn registry_probe_answers_on_real_windows() {
    assert!(super::system_dark_bg().is_some());
}

/// The native listener may be inside synchronous WM_COPYDATA. It only
/// queues a recall; the Slint loop may create the next window after delivery.
#[cfg(target_os = "linux")]
#[test]
fn main_window_rebuild_is_dispatched_to_main_thread() {
    let source = crate_code("slint_host/desktop.rs");
    let offer = crate::commands::guard_scan::impl_method_body(&source, "    fn offer_page(");
    let queued = offer
        .find("slint::invoke_from_event_loop(move || {")
        .unwrap();
    let reveal = offer.find("windows.reveal(page)").unwrap();
    assert!(queued < reveal);
    assert!(!offer.contains("Dashboard::new()"));
    let restore = crate::commands::guard_scan::impl_method_body(&source, "    fn reveal(");
    let committed = restore.find("self.product.cleanup.is_committed()").unwrap();
    let mount = restore.find("self.mount(false)").unwrap();
    let wake = restore.find("self.product.recall.wake.request()").unwrap();
    assert!(committed < mount && mount < wake);
    let attach = crate::commands::guard_scan::impl_method_body(&source, "    fn mount(self:");
    assert!(attach.contains("Dashboard::new()") && attach.contains("WindowPlacement::bind("));
    assert!(attach.contains("&self.ingress"));
    assert_eq!(source.matches("Dashboard::new()").count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_main_window_reuses_the_published_owner_for_theme_and_creation() {
    let source = crate_code("slint_host/desktop.rs");
    let body = crate::commands::guard_scan::impl_method_body(&source, "    fn mount(self:");
    let create = body.find("Dashboard::new()").unwrap();
    let owner = body.find("let product = &self.product").unwrap();
    let binding = body.find("super::bind_desktop(").unwrap();
    let placement = body.find("WindowPlacement::bind(").unwrap();
    assert!(create < owner && owner < binding && binding < placement);
    let mount_args: String = body[binding..placement].split_whitespace().collect();
    assert!(mount_args.starts_with("super::bind_desktop(&ui,product,"));
    let view = crate_code("slint_host/view.rs");
    let bind = crate::commands::guard_scan::top_level_fn_body(&view, "pub(crate) fn bind_desktop(");
    let owner_args: String = bind.split_whitespace().collect();
    assert!(
        owner_args.contains("View::attach(ui,product.runtime.clone(),product.executor.clone(),")
    );
    let refresh = crate::commands::guard_scan::impl_method_body(&view, "    fn refresh(&self, ui:");
    assert!(refresh.contains("let owner = runtime(&self.owner)"));
    assert!(refresh.contains("owner.config().observe_published_projection("));
    assert!(refresh.contains("appearance::SavedAppearance::read"));
    assert!(refresh.contains("appearance::bind(ui, value.resolve())"));
    let appearance = crate_code("slint_host/appearance.rs");
    assert!(appearance.contains("SlintTheme::from_saved(config.get(\"uiTheme\")"));
}

#[cfg(desktop)]
#[test]
fn main_window_native_menu_is_macos_only() {
    use crate::commands::guard_scan::{impl_method_body, top_level_fn_body};

    let desktop = crate_code("slint_host/desktop.rs");
    assert!(desktop.contains("desktop_instance::install_session(product)?"));
    let instance = crate_code("desktop_instance.rs");
    let mac = crate_code("desktop_instance/macos_session.rs");
    let other = crate_code("desktop_instance/session.rs");
    assert!(instance
        .contains("#[cfg(all(desktop, target_os = \"macos\"))]\npub(crate) use macos_session::"));
    let session = top_level_fn_body(&mac, "pub(crate) fn install_session(");
    let menu = top_level_fn_body(&mac, "fn install_menu(");
    assert!(session.contains("install_menu("));
    assert!(menu.contains("app.setMainMenu(") && menu.contains("sel!(performClose:)"));
    let view = crate_code("slint_host/view.rs");
    assert!(view.contains("crate::desktop_instance::refresh_menu_labels(lang)"));
    let refresh = impl_method_body(&mac, "    fn refresh(");
    assert!(refresh.contains("self.language == language"));
    assert!(refresh.contains("self.close.setTitle(") && refresh.contains("quit.setTitle("));
    assert!(!refresh.contains("install_menu") && !refresh.contains("addItem("));
    assert!(
        menu.contains("i18n::mac_system_lang()") && menu.contains("system_label(action.title)")
    );
    assert!(session.contains("(edit_menu::perform)") && menu.contains("item.setTarget("));
    let edit = crate_code("desktop_instance/macos_session/edit_menu.rs");
    let dispatch = top_level_fn_body(&edit, "pub(super) unsafe extern \"C-unwind\" fn perform(");
    let modal = dispatch
        .find("app.modalWindow().or_else(|| app.keyWindow())")
        .unwrap();
    let sheet = dispatch.find("window.attachedSheet()").unwrap();
    let focus = dispatch.find("window.firstResponder()").unwrap();
    let winit = dispatch
        .find("object.class().name() == c\"WinitView\"")
        .unwrap();
    let forward = dispatch.find("action.send_to_winit(").unwrap();
    let native = dispatch
        .find("app.sendAction_to_from(action.selector, None")
        .unwrap();
    assert!(modal < sheet && sheet < focus && focus < winit && winit < forward && forward < native);
    for src in [&desktop, &other] {
        assert!(!src.contains("install_menu(") && !src.contains(".set_menu("));
    }
}

#[cfg(desktop)]
#[test]
fn desktop_window_buttons_use_native_state_and_the_main_close_owner() {
    let desktop = crate_code("slint_host/desktop.rs");
    let mount = crate::commands::guard_scan::impl_method_body(&desktop, "    fn mount(");
    assert!(mount.contains(
        "#[cfg(any(target_os = \"linux\", target_os = \"windows\"))]\n        frame::bind(&ui);"
    ));
    assert!(mount.contains("WindowPlacement::bind("));
    assert!(mount.contains("closing.request_close(has_tray, weak.clone())"));

    let frame = crate_code("slint_host/desktop/frame.rs");
    assert!(frame.contains("dispatch_event(WindowEvent::CloseRequested)"));
    assert!(frame.contains("window.set_minimized(true)"));
    assert!(frame.contains("window.set_maximized(!window.is_maximized())"));
    assert!(frame.contains("window.drag_window()"));
    assert!(frame.contains("window.show_window_menu("));
    assert_eq!(frame.matches("set_desktop_window_maximized(").count(), 1);
    assert!(frame.contains(".with_winit_window(|window| window.is_maximized())"));
    assert!(frame.contains("ui.set_desktop_window_maximized(maximized)"));
    assert!(!frame.contains("slint::quit_event_loop("));
}
