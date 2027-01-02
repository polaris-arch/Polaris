//! Draw the departing mobile home picker without keeping it on the input stack.
use crate::Dashboard;
use i_slint_core::{
    input::FocusReason,
    item_tree::{ItemTreeRc, ParentItemTraversalMode},
    window::{PopupWindowLocation, WindowInner},
};
use slint::ComponentHandle;

pub fn install(ui: &Dashboard) {
    install_with_observer(ui, |_, _| {});
}

/// Observe the actual outgoing sheet after the window accepts it, before the
/// input popup closes. Observers must not keep a strong reference to the sheet.
pub fn install_with_observer(ui: &Dashboard, retained: impl Fn(i32, &ItemTreeRc) + 'static) {
    ui.set_animate_mobile_sheets(true);
    let weak = ui.as_weak();
    ui.on_retain_picker_picture(move |released| {
        let Some(ui) = weak.upgrade() else {
            return false;
        };
        let window = WindowInner::from_pub(ui.window());
        let sheet = {
            let stack = window.active_popups();
            // The home picker owns the entire window. Never retain a child menu.
            let [popup] = &*stack else { return false };
            if !matches!(popup.location, PopupWindowLocation::ChildWindow(_)) {
                return false;
            }
            popup.component.clone()
        };
        // Back (or a model update) may interrupt a press on a row or a toolbar
        // action. A normal click already owns its release and must not re-enter dispatch.
        if !released {
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerExited);
        }
        // A tap needn't have a previously focused launcher. In that case normal
        // popup close alone would leave the retained search field owning the IME.
        let focus = window.focus_item.borrow().upgrade();
        if let Some(item) = focus {
            let mut root = item.clone();
            while let Some(parent) = root.parent_item(ParentItemTraversalMode::StopAtPopups) {
                root = parent;
            }
            if root.is_root_item_of(&sheet) {
                window.set_focus_item(&item, false, FocusReason::PopupActivation);
            }
        }
        if window.add_overlay(&sheet).is_err() {
            return false;
        }
        retained(ui.get_home_picker_session(), &sheet);
        true
    });
    let weak = ui.as_weak();
    ui.on_release_picker_picture(move || {
        if let Some(ui) = weak.upgrade() {
            WindowInner::from_pub(ui.window()).clear_overlays();
        }
    });
}
