//! The main window draws behind the AppKit title bar. Keep the native
//! controls on their system edge, centered over the collapsed sidebar.
use objc2_app_kit::{NSView, NSWindowButton, NSWindowStyleMask};
use polaris_slint_desktop_surface::Dashboard;
use slint::winit_030::winit::{
    platform::macos::WindowAttributesExtMacOS,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{Window, WindowAttributes},
};
use std::cell::Cell;

thread_local! {
    static CREATING_MAIN: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn dashboard() -> Result<Dashboard, slint::PlatformError> {
    CREATING_MAIN.set(true);
    let ui = Dashboard::new();
    CREATING_MAIN.set(false);
    ui
}

pub(super) fn window_attributes(attrs: WindowAttributes) -> WindowAttributes {
    if CREATING_MAIN.get() {
        attrs
            .with_title_hidden(true)
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
    } else {
        crate::slint_extras::window_attributes(attrs)
    }
}

pub(in crate::slint_host) fn align(ui: &Dashboard, native: &Window) {
    let Ok(handle) = native.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: Winit keeps its content view alive for this main-thread call.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let Some(window) = view.window() else { return };
    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        return;
    }
    let [Some(close), Some(minimize), Some(zoom)] = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .map(|kind| window.standardWindowButton(kind)) else {
        return;
    };
    let width = window.frame().size.width;
    let center = (close.convertRect_toView(close.bounds(), None).mid().x
        + zoom.convertRect_toView(zoom.bounds(), None).mid().x)
        / 2.0;
    let right = center > width / 2.0;
    ui.set_mac_titlebar_right(right);
    let inset = f64::from(ui.get_mac_button_inset());
    let offset = if right { width - inset } else { inset } - center;
    // AppKit lays out the buttons again after a resize or a fullscreen transition.
    // Use the actual group spacing rather than assuming a particular OS version.
    for button in [close, minimize, zoom] {
        let mut origin = button.frame().origin;
        origin.x += offset;
        let top =
            window.frame().size.height - button.convertRect_toView(button.bounds(), None).max().y;
        origin.y = (origin.y + top - 14.0).max(0.0);
        if origin != button.frame().origin {
            button.setFrameOrigin(origin);
        }
    }
}
