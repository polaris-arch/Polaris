use crate::{ActivityOperation, ApplicationPage, Dashboard};
use slint::ComponentHandle;
use std::ops::ControlFlow;

use i_slint_core::{
    accessibility::{accessible_descendents, AccessibleStringProperty},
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
            if item_id(&item) == "polaris.logs.clear" {
                ControlFlow::Break(item.is_visible() && contains(item, point))
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap_or(false)
}

fn item_id(item: &ItemRc) -> slint::SharedString {
    item.accessible_string_property(AccessibleStringProperty::Id)
        .unwrap_or_default()
}

fn ancestors(item: ItemRc) -> impl Iterator<Item = ItemRc> {
    std::iter::successors(Some(item), |item| {
        item.parent_item(ParentItemTraversalMode::StopAtPopups)
    })
}

fn tools_panel(popup: &PopupWindow) -> bool {
    accessible_descendents(&ItemRc::new_root(popup.component.clone())).any(|item| {
        matches!(
            item_id(&item).as_str(),
            "polaris.nodes.tools" | "polaris.logs.tools"
        )
    })
}

fn hits_connection_host(row: &ItemRc, point: LogicalPoint) -> bool {
    // Only the visible host cell opens the inspector. In particular, never
    // forward an outside press to Close or a bulk operation.
    let host = |item: &ItemRc| item_id(item) == "polaris.connections.host";
    if !accessible_descendents(row).any(|item| host(&item)) {
        return false;
    }
    let Some(rows) = row.parent_item(ParentItemTraversalMode::StopAtPopups) else {
        return false;
    };
    let hit = accessible_descendents(&rows)
        .any(|item| host(&item) && contains(&item, point) && item.is_visible());
    // A partially visible row can extend under the header. The point itself
    // must be within the list's clip, not just the cell's uncut bounds.
    hit && ancestors(rows)
        .all(|item| !item.borrow().as_ref().clips_children() || contains(&item, point))
}

/// Dismiss only the obstructing menu before Slint dispatches the original
/// press. Never synthesize a second click or route through a modal surface.
pub fn prepare_tool_press(ui: &Dashboard, at: slint::LogicalPosition, primary: bool) {
    if ui.get_privacy_covered() {
        return;
    }
    let window = ui.window();
    let page = ui.get_page();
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
    let Some(menu) = popups.last() else { return };
    let point = LogicalPoint::new(at.x, at.y);
    if popup_hit(menu, point) != Some(false) || ui.get_viewport().mobile {
        return;
    }
    let Some(trigger) = menu.parent_item.upgrade() else {
        return;
    };
    let rail = || ui.invoke_in_desktop_rail(at.x);
    let mut outer = None;
    let forward = match &*popups {
        [popup] if !ui.get_popovers_covered() => match item_id(&trigger).as_str() {
            "polaris.routing.policy" | "polaris.routing.resource-update-info"
                if page == ApplicationPage::Routing =>
            {
                !contains(&trigger, point)
            }
            "polaris.nodes.subscription-menu" if page == ApplicationPage::Nodes => {
                !contains(&trigger, point)
                    && (rail()
                        || ancestors(trigger).any(|item| {
                            item_id(&item) == "polaris.nodes.subscription" && contains(&item, point)
                        }))
            }
            _ if page == ApplicationPage::Connections => hits_connection_host(&trigger, point),
            _ => rail() && tools_panel(popup),
        },
        [panel, _] if tools_panel(panel) => match popup_hit(panel, point) {
            Some(true) => !contains(&trigger, point),
            Some(false) if !ui.get_popovers_covered() => {
                // A filtered list can change under the pointer. Let Slint
                // consume that press on the outer panel except on the fixed rail.
                if rail() {
                    outer = Some(panel.popup_id);
                }
                true
            }
            _ => false,
        },
        _ => false,
    };
    if forward {
        let id = menu.popup_id;
        drop(popups);
        inner.close_popup(id);
        if let Some(id) = outer {
            inner.close_popup(id);
        }
    }
}
