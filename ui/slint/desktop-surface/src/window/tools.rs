use crate::{ActivityOperation, ApplicationPage, Dashboard};
use slint::ComponentHandle;
use std::ops::ControlFlow;

use i_slint_core::{
    accessibility::AccessibleStringProperty,
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::PopupClosePolicy,
    lengths::LogicalPoint,
    window::{PopupWindow, PopupWindowLocation, WindowInner, WindowKind},
};

fn popup_hit(popup: &PopupWindow, point: LogicalPoint) -> Option<bool> {
    let PopupWindowLocation::ChildWindow(origin) = popup.location else {
        return None;
    };
    if !matches!(popup.window_kind, WindowKind::Popup)
        || popup.close_policy != PopupClosePolicy::CloseOnClickOutside
    {
        return None;
    }
    Some(
        ItemRc::new_root(popup.component.clone())
            .geometry()
            .contains(point - origin.to_vector()),
    )
}

fn contains(item: &ItemRc, point: LogicalPoint) -> bool {
    let offset = item.map_to_native_window(LogicalPoint::default());
    item.geometry().contains(point - offset.to_vector())
}

/// Only a press inside the visible confirmation can reuse an armed Clear.
/// This walk is limited to the open log panel during its confirmation interval.
fn hits_log_clear(window: &slint::Window, at: slint::LogicalPosition) -> bool {
    let popups = WindowInner::from_pub(window).active_popups();
    let [panel] = &*popups else { return false };
    let point = LogicalPoint::new(at.x, at.y);
    if popup_hit(panel, point) != Some(true) {
        return false;
    }
    ItemRc::new_root(panel.component.clone())
        .visit_descendants(|item| {
            if item
                .accessible_string_property(AccessibleStringProperty::Id)
                .as_deref()
                == Some("polaris.logs.clear")
            {
                ControlFlow::Break(item.is_visible() && contains(item, point))
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap_or(false)
}

/// Slint normally consumes an outside press when dismissing a popup. Inside a
/// tool panel only dismiss its drop-down, before dispatching the original press.
pub fn prepare_tool_press(ui: &Dashboard, at: slint::LogicalPosition, primary: bool) {
    let page = ui.get_page();
    if !matches!(page, ApplicationPage::Nodes | ApplicationPage::Logs) || ui.get_privacy_covered() {
        return;
    }
    let window = ui.window();
    if page == ApplicationPage::Logs {
        let data = ui.get_activity_paging();
        if data.confirmation
            && data.confirm_operation == ActivityOperation::ClearLogs
            && (!primary || !hits_log_clear(window, at))
        {
            ui.invoke_activity_operation_requested(ActivityOperation::CancelLogClear);
        }
    }
    if !primary {
        return;
    }
    let inner = WindowInner::from_pub(window);
    let popups = inner.active_popups();
    let [panel, menu] = &*popups else { return };
    let point = LogicalPoint::new(at.x, at.y);
    if popup_hit(panel, point) != Some(true) || popup_hit(menu, point) != Some(false) {
        return;
    }
    let Some(trigger) = menu.parent_item.upgrade() else {
        return;
    };
    // Leave a repeat press to Slint, otherwise it would reopen the same menu.
    if contains(&trigger, point) {
        return;
    }
    let mut ancestors = std::iter::successors(Some(trigger), |item| {
        item.parent_item(ParentItemTraversalMode::StopAtPopups)
    });
    if ancestors.any(|item| {
        matches!(
            item.accessible_string_property(AccessibleStringProperty::Id)
                .as_deref(),
            Some("polaris.nodes.tools" | "polaris.logs.tools")
        )
    }) {
        let id = menu.popup_id;
        drop(popups);
        inner.close_popup(id);
    }
}
