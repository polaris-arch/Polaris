//! Read and operate on accessibility items from the rendered Slint window.
use std::cell::{Cell, RefCell};

use i_slint_core::{
    accessibility::{
        accessible_descendents, find_exposed_text_input, nearest_accessible_item,
        AccessibilityAction, AccessibleStringProperty as Property, SupportedAccessibilityAction,
    },
    item_tree::{ItemRc, ItemWeak, ParentItemTraversalMode},
    items::{AccessibleRole as Role, FocusReason},
    window::{PopupWindowLocation, WindowInner, WindowKind},
};
use slint::{SharedString, Window};

#[cfg(target_os = "ios")]
use super::UIKitRect as Frame;
#[cfg(target_os = "android")]
use i_slint_core::items::{Flickable, ScrollBehavior};
#[cfg(target_os = "android")]
use polaris_application_ui::mobile_chrome::Rect as Frame;
#[cfg(target_os = "android")]
use slint::{
    platform::{PointerEventButton, WindowEvent, WindowEventDispatchResult},
    LogicalPosition,
};

const ENABLED: u8 = 1;
const SELECTED: u8 = 2;
const FOCUSED: u8 = 4;
const ACTIVATE: u8 = 8;
const INCREMENT: u8 = 16;
const DECREMENT: u8 = 32;
#[cfg(target_os = "android")]
const EXPAND: u8 = 64;

#[repr(C)]
#[cfg(target_os = "ios")]
pub(super) struct Element {
    id: u64,
    frame: Frame,
    role: u8,
    flags: u8,
    label: *const u8,
    label_len: usize,
    value: *const u8,
    value_len: usize,
}

pub(super) struct Entry<'a> {
    pub(super) id: u64,
    pub(super) frame: Frame,
    pub(super) flags: u8,
    pub(super) label: &'a str,
    pub(super) value: &'a str,
    pub(super) item: &'a ItemRc,
    #[cfg(target_os = "android")]
    pub(super) scroll: u8,
}

struct Node {
    id: u64,
    item: ItemWeak,
    label: SharedString,
    semantic_id: Option<SharedString>,
}

#[derive(Default)]
pub(super) struct Accessibility {
    nodes: RefCell<Vec<Node>>,
    next_id: Cell<u64>,
}

pub(super) struct Context<'a> {
    pub(super) window: &'a Window,
    #[cfg(target_os = "android")]
    pub(super) rtl: bool,
    pub(super) scope: Option<&'static str>,
    pub(super) panes: &'a [Frame],
    pub(super) keyboard: Frame,
}

impl Accessibility {
    #[cfg(target_os = "android")]
    pub(super) fn forget(&self) {
        self.nodes.borrow_mut().clear();
    }

    #[cfg(target_os = "ios")]
    pub(super) fn visit(&self, context: Context<'_>, mut receive: impl FnMut(Element)) {
        self.walk(context, |entry| {
            receive(Element {
                id: entry.id,
                frame: entry.frame,
                role: native_role(entry.item),
                flags: entry.flags,
                label: entry.label.as_ptr(),
                label_len: entry.label.len(),
                value: entry.value.as_ptr(),
                value_len: entry.value.len(),
            });
        });
    }

    pub(super) fn walk(&self, context: Context<'_>, mut receive: impl FnMut(Entry<'_>)) {
        let old = self.nodes.take();
        let Some(root) = context.root() else { return };
        #[cfg(target_os = "android")]
        let combo_popup = context.is_combo_popup(&root);
        let focused = WindowInner::from_pub(context.window)
            .focus_item
            .borrow()
            .upgrade()
            .map(nearest_accessible_item);
        let mut nodes = Vec::new();
        visit_items(&root, &mut |item| {
            let Some(frame) = context.frame(&item) else {
                return;
            };
            let Some(label) = label(&item) else { return };
            let weak = item.downgrade();
            let semantic_id = item.accessible_string_property(Property::Id);
            let id = old
                .iter()
                .find(|node| {
                    node.label == label && node.item == weak && node.semantic_id == semantic_id
                })
                .map(|node| node.id)
                .unwrap_or_else(|| {
                    let id = self.next_id.get() + 1;
                    self.next_id.set(id);
                    id
                });
            let role = item.accessible_role();
            // The original editor owns editable and secure text. The platform
            // projection does not receive a second copy of its text value.
            let value = if role == Role::TextInput {
                SharedString::default()
            } else {
                item.accessible_string_property(Property::Value)
                    .unwrap_or_default()
            };
            let mut flags = actions(&item);
            #[cfg(target_os = "android")]
            if combo_popup && selectable_row(&item) && flags & ENABLED != 0 {
                flags |= ACTIVATE;
            }
            if is_true(&item, Property::Checked) || is_true(&item, Property::ItemSelected) {
                flags |= SELECTED;
            }
            if focused.as_ref() == Some(&item) {
                flags |= FOCUSED;
            }
            receive(Entry {
                id,
                frame,
                flags,
                label: label.as_str(),
                value: value.as_str(),
                item: &item,
                #[cfg(target_os = "android")]
                scroll: u8::from(context.scroll_target(&root, &item, true).is_some())
                    | (u8::from(context.scroll_target(&root, &item, false).is_some()) << 1),
            });
            nodes.push(Node {
                id,
                item: weak,
                label,
                semantic_id,
            });
        });
        self.nodes.replace(nodes);
    }

    pub(super) fn perform(&self, context: Context<'_>, id: u64, command: u8) -> bool {
        let Some(root) = context.root() else {
            return false;
        };
        let item = {
            let nodes = self.nodes.borrow();
            nodes.iter().find(|node| node.id == id).and_then(|node| {
                let item = node.item.upgrade()?;
                (label(&item).as_ref() == Some(&node.label)
                    && item.accessible_string_property(Property::Id) == node.semantic_id)
                    .then_some(item)
            })
        };
        let Some(item) = item else { return false };
        let mut ancestor = Some(item.clone());
        while ancestor.as_ref().is_some_and(|item| *item != root) {
            ancestor =
                ancestor.and_then(|item| item.parent_item(ParentItemTraversalMode::StopAtPopups));
        }
        let Some(frame) = context.frame(&item).filter(|_| ancestor.is_some()) else {
            return false;
        };
        #[cfg(not(target_os = "android"))]
        let _ = frame;
        let allowed = actions(&item);
        let action = match command {
            0 if allowed & ACTIVATE != 0 => AccessibilityAction::Default,
            1 if allowed & INCREMENT != 0 => AccessibilityAction::Increment,
            2 if allowed & DECREMENT != 0 => AccessibilityAction::Decrement,
            #[cfg(target_os = "android")]
            3 if allowed & EXPAND != 0 => AccessibilityAction::Expand,
            #[cfg(target_os = "android")]
            4 | 5 => {
                let Some((scroll, position)) = context.scroll_target(&root, &item, command == 4)
                else {
                    return false;
                };
                let Some(flick) = scroll.downcast::<Flickable>() else {
                    return false;
                };
                let flick = flick.as_pin_ref();
                let previous = (flick.content_x(), flick.content_y());
                flick.scroll_to(&scroll, position, ScrollBehavior::Instant);
                return (flick.content_x(), flick.content_y()) != previous;
            }
            #[cfg(target_os = "android")]
            0 if allowed & ENABLED != 0
                && context.is_combo_popup(&root)
                && selectable_row(&item) =>
            {
                // Stock Slint ComboBox rows use an internal TouchArea instead of
                // exposing Default. Dispatch only to the current visible option.
                let position =
                    LogicalPosition::new(frame.x + frame.width / 2.0, frame.y + frame.height / 2.0);
                let button = PointerEventButton::Left;
                let pressed = context
                    .window
                    .dispatch_event_with_result(WindowEvent::PointerPressed { position, button });
                if !matches!(pressed, Ok(WindowEventDispatchResult::Accepted)) {
                    return false;
                }
                return matches!(
                    context
                        .window
                        .dispatch_event_with_result(WindowEvent::PointerReleased {
                            position,
                            button
                        }),
                    Ok(WindowEventDispatchResult::Accepted)
                );
            }
            _ => return false,
        };
        if command == 0 && item.accessible_role() == Role::TextInput {
            if let Some((input, _)) = find_exposed_text_input(&item) {
                WindowInner::from_pub(context.window).set_focus_item(
                    &input,
                    true,
                    FocusReason::Programmatic,
                );
                return true;
            }
        }
        item.accessible_action(&action);
        true
    }
}

impl Context<'_> {
    fn root(&self) -> Option<ItemRc> {
        let window = WindowInner::from_pub(self.window);
        let root = ItemRc::new_root(window.try_component()?);
        let root = match self.scope {
            Some(id) => accessible_descendents(&root)
                .find(|item| item.accessible_string_property(Property::Id).as_deref() == Some(id)),
            None => Some(root),
        }?;
        window.popups_generation();
        if let Some(popup) = window.active_popups().iter().rev().find(|popup| {
            matches!(popup.location, PopupWindowLocation::ChildWindow(_))
                && !matches!(popup.window_kind, WindowKind::ToolTip)
        }) {
            let belongs_to_scope = std::iter::successors(popup.parent_item.upgrade(), |item| {
                item.parent_item(ParentItemTraversalMode::FindAllParents)
            })
            .any(|item| item == root);
            return belongs_to_scope.then(|| ItemRc::new_root(popup.component.clone()));
        }
        Some(root)
    }

    #[cfg(target_os = "android")]
    fn is_combo_popup(&self, root: &ItemRc) -> bool {
        WindowInner::from_pub(self.window)
            .active_popups()
            .iter()
            .any(|popup| {
                ItemRc::new_root(popup.component.clone()) == *root
                    && std::iter::successors(popup.parent_item.upgrade(), |item| {
                        item.parent_item(ParentItemTraversalMode::StopAtPopups)
                    })
                    .any(|item| item.accessible_role() == Role::Combobox)
            })
    }

    #[cfg(target_os = "android")]
    fn scroll_target(
        &self,
        root: &ItemRc,
        item: &ItemRc,
        forward: bool,
    ) -> Option<(ItemRc, LogicalPosition)> {
        let mut ancestor = Some(item.clone());
        while let Some(item) = ancestor {
            if let Some(flick) = item.downcast::<Flickable>() {
                let flick = flick.as_pin_ref();
                if let Some(frame) = self.frame(&item).filter(|_| flick.interactive()) {
                    let size = item.geometry().size;
                    let x = -flick.content_x().get();
                    let y = -flick.content_y().get();
                    let max_y = (flick.content_height().get() - size.height).max(0.0);
                    let step = if forward { frame.height } else { -frame.height };
                    let next_y = (y + step).clamp(0.0, max_y);
                    if (next_y - y).abs() >= 1.0 {
                        return Some((item, LogicalPosition::new(x, next_y)));
                    }
                    // Horizontal tab strips scroll in reading order before
                    // passing the action on to a containing page.
                    let max_x = (flick.content_width().get() - size.width).max(0.0);
                    let step = if forward != self.rtl {
                        frame.width
                    } else {
                        -frame.width
                    };
                    let next_x = (x + step).clamp(0.0, max_x);
                    if (next_x - x).abs() >= 1.0 {
                        return Some((item, LogicalPosition::new(next_x, y)));
                    }
                }
            }
            if item == *root {
                break;
            }
            ancestor = item.parent_item(ParentItemTraversalMode::StopAtPopups);
        }
        None
    }

    fn frame(&self, item: &ItemRc) -> Option<Frame> {
        if !item.is_visible() {
            return None;
        }
        let mut rect = window_rect(item);
        let mut current = item.parent_item(ParentItemTraversalMode::StopAtPopups);
        while let Some(ancestor) = current {
            if ancestor.borrow().as_ref().clips_children() {
                rect = intersection(rect, window_rect(&ancestor))?;
            }
            current = ancestor.parent_item(ParentItemTraversalMode::StopAtPopups);
        }
        self.panes
            .iter()
            .filter_map(|pane| intersection(rect, *pane))
            .filter_map(|frame| clear_of_keyboard(frame, self.keyboard))
            .max_by(|first, second| area(*first).total_cmp(&area(*second)))
    }
}

fn visit_items(root: &ItemRc, receive: &mut impl FnMut(ItemRc)) {
    for item in accessible_descendents(root) {
        let role = native_role(&item);
        if role != 0 {
            receive(item.clone());
        }
        if role == 0 || item.accessible_role() == Role::ListItem {
            visit_items(&item, receive);
        }
    }
}

fn label(item: &ItemRc) -> Option<SharedString> {
    [
        Property::Label,
        Property::PlaceholderText,
        Property::Description,
    ]
    .into_iter()
    .find_map(|property| {
        item.accessible_string_property(property)
            .filter(|text| !text.trim().is_empty())
    })
    .or_else(|| {
        #[cfg(target_os = "android")]
        if item.accessible_role() == Role::Combobox {
            return Some(SharedString::default());
        }
        None
    })
}

#[cfg(target_os = "android")]
fn selectable_row(item: &ItemRc) -> bool {
    item.accessible_role() == Role::ListItem && is_true(item, Property::ItemSelectable)
}

fn is_true(item: &ItemRc, property: Property) -> bool {
    item.accessible_string_property(property).as_deref() == Some("true")
}

fn actions(item: &ItemRc) -> u8 {
    if item
        .accessible_string_property(Property::Enabled)
        .as_deref()
        == Some("false")
    {
        return 0;
    }
    let supported = item.supported_accessibility_actions();
    let mut flags = ENABLED;
    if supported.contains(SupportedAccessibilityAction::Default)
        || (item.accessible_role() == Role::TextInput && find_exposed_text_input(item).is_some())
    {
        flags |= ACTIVATE;
    }
    if supported.contains(SupportedAccessibilityAction::Increment) {
        flags |= INCREMENT;
    }
    if supported.contains(SupportedAccessibilityAction::Decrement) {
        flags |= DECREMENT;
    }
    #[cfg(target_os = "android")]
    if supported.contains(SupportedAccessibilityAction::Expand) {
        flags |= EXPAND;
    }
    flags
}

fn native_role(item: &ItemRc) -> u8 {
    match item.accessible_role() {
        Role::Text => 1,
        Role::Button | Role::Combobox | Role::Tab => 2,
        Role::Checkbox | Role::Switch | Role::RadioButton => 3,
        Role::TextInput => 4,
        Role::Image => 5,
        Role::Slider | Role::Spinbox => 6,
        Role::ProgressIndicator => 7,
        Role::None => 0,
        _ if item
            .supported_accessibility_actions()
            .contains(SupportedAccessibilityAction::Default) =>
        {
            2
        }
        Role::ListItem => 1,
        _ => 0,
    }
}

fn window_rect(item: &ItemRc) -> Frame {
    let rect = item.geometry();
    let origin = item.map_to_native_window(rect.origin);
    Frame {
        x: origin.x,
        y: origin.y,
        width: rect.size.width,
        height: rect.size.height,
    }
}

fn area(rect: Frame) -> f32 {
    rect.width * rect.height
}

fn intersection(a: Frame, b: Frame) -> Option<Frame> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let width = (a.x + a.width).min(b.x + b.width) - x;
    let height = (a.y + a.height).min(b.y + b.height) - y;
    (width > 0.0 && height > 0.0).then_some(Frame {
        x,
        y,
        width,
        height,
    })
}

fn clear_of_keyboard(frame: Frame, keyboard: Frame) -> Option<Frame> {
    let Some(blocked) = intersection(frame, keyboard) else {
        return Some(frame);
    };
    let right = blocked.x + blocked.width;
    let bottom = blocked.y + blocked.height;
    [
        Frame {
            width: blocked.x - frame.x,
            ..frame
        },
        Frame {
            height: blocked.y - frame.y,
            ..frame
        },
        Frame {
            x: right,
            width: frame.x + frame.width - right,
            ..frame
        },
        Frame {
            y: bottom,
            height: frame.y + frame.height - bottom,
            ..frame
        },
    ]
    .into_iter()
    .filter(|candidate| candidate.width > 0.0 && candidate.height > 0.0)
    .max_by(|first, second| area(*first).total_cmp(&area(*second)))
}
