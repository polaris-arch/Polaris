//! Project the rendered Slint items into the existing Android window.
use std::{
    cell::{Cell, RefCell},
    pin::Pin,
    sync::atomic::Ordering,
};

use i_slint_core::{
    accessibility::{find_exposed_text_input, AccessibleStringProperty as Property},
    item_tree::ItemWeak,
    items::AccessibleRole as Role,
    properties::PropertyTracker,
    window::WindowInner,
};
use jni::{jni_sig, jni_str, objects::JObject, sys, EnvUnowned, JavaVM};
use serde::Serialize;
use slint::{ComponentHandle, SharedString};

use super::{active_host, slint_accessibility, Dashboard, Host, PreparedFrame, Rect};

pub(super) struct Request {
    generation: i64,
    ticket: i64,
    locked: bool,
    revision: i64,
    id: u64,
    command: u8,
}

#[derive(PartialEq)]
enum Scope {
    Page(polaris_slint_desktop_surface::ApplicationPage),
    Privacy,
    Vpn(SharedString),
    Pending(SharedString),
    NodeEditor,
    RoutingEditor,
    PageTools,
}

impl Scope {
    fn current(ui: &Dashboard, frame: PreparedFrame) -> Option<Self> {
        let covered = ui.get_privacy_covered();
        if covered != frame.locked || !privacy_allows(covered) {
            return None;
        }
        let vpn = ui.get_vpn_auth();
        let pending = ui.get_pending_model();
        Some(if covered {
            Self::Privacy
        } else if !vpn.ticket.is_empty() {
            Self::Vpn(vpn.ticket)
        } else if pending.open {
            Self::Pending(pending.ticket)
        } else if ui.get_node_sheet_available() {
            Self::NodeEditor
        } else if ui.get_quick_actions_open() {
            Self::PageTools
        } else if ui.get_page() == polaris_slint_desktop_surface::ApplicationPage::Routing
            && ui.get_routing_form_open()
        {
            Self::RoutingEditor
        } else {
            Self::Page(ui.get_page())
        })
    }

    fn item_id(&self) -> Option<&'static str> {
        match self {
            Self::Page(_) => None,
            Self::Privacy => Some("polaris.privacy"),
            Self::Vpn(_) => Some("polaris.vpn-auth"),
            Self::Pending(_) => Some("polaris.pending-review"),
            Self::NodeEditor => Some("polaris.node-editor"),
            Self::RoutingEditor => Some("polaris.routing-entity"),
            Self::PageTools => Some("polaris.page-tools"),
        }
    }
}

fn privacy_allows(locked: bool) -> bool {
    locked || !crate::commands::config::PRIVACY_MODE.load(Ordering::Acquire)
}

struct Snapshot {
    frame: PreparedFrame,
    scope: Scope,
    revision: i64,
    nodes: String,
}

#[derive(Default)]
pub(super) struct Surface {
    tree: slint_accessibility::Accessibility,
    generation: Cell<i64>,
    panes: RefCell<Vec<Rect>>,
    focus: RefCell<ItemWeak>,
    tracked: Pin<Box<PropertyTracker<true>>>,
    snapshot: RefCell<Option<Snapshot>>,
    next_revision: Cell<i64>,
    pending: Cell<bool>,
    scrolled: Cell<bool>,
}

impl Surface {
    pub(super) fn set_generation(&self, host: &Host, generation: i64) {
        if self.generation.get() != generation {
            self.invalidate(host);
            self.generation.set(generation);
        }
    }

    pub(super) fn invalidate(&self, host: &Host) {
        self.snapshot.borrow_mut().take();
        self.pending.set(false);
        self.scrolled.set(false);
        self.tracked.set_dirty();
        self.tree.forget();
        if host.accessibility_revision.swap(0, Ordering::AcqRel) != 0 {
            publish(host, self.generation.get(), 0, false, 0, false, "[]");
        }
    }

    pub(super) fn set_panes(&self, panes: Vec<Rect>) {
        if *self.panes.borrow() != panes {
            self.panes.replace(panes);
            self.tracked.set_dirty();
        }
    }

    pub(super) fn needs_frame(&self) -> bool {
        self.generation.get() != 0 && self.tracked.is_dirty()
    }

    pub(super) fn capture(&self, host: &Host, ui: &Dashboard, frame: PreparedFrame) -> bool {
        if self.generation.get() == 0 {
            return false;
        }
        let Some(scope) = Scope::current(ui, frame) else {
            self.invalidate(host);
            return false;
        };
        if self
            .snapshot
            .borrow()
            .as_ref()
            .is_some_and(|snapshot| snapshot.scope != scope)
        {
            self.invalidate(host);
        }
        let focus = WindowInner::from_pub(ui.window())
            .focus_item
            .borrow()
            .clone();
        if *self.focus.borrow() != focus {
            self.focus.replace(focus);
            self.tracked.set_dirty();
        }
        if self
            .snapshot
            .borrow()
            .as_ref()
            .map(|snapshot| snapshot.frame)
            != Some(frame)
        {
            self.tracked.set_dirty();
        }
        let Some(nodes) = self.tracked.as_ref().evaluate_if_dirty(|| {
            let mut nodes = Vec::new();
            let panes = self.panes.borrow();
            let scale = ui.window().scale_factor();
            if !panes.is_empty() {
                self.tree.walk(context(ui, &scope, &panes), |entry| {
                    if let Some(node) = Node::from_entry(entry, scale) {
                        nodes.push(node);
                    }
                });
            }
            serde_json::to_string(&nodes).expect("Android accessibility nodes are serializable")
        }) else {
            return false;
        };
        let mut snapshot = self.snapshot.borrow_mut();
        if !self.scrolled.get()
            && snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.frame == frame && snapshot.nodes == nodes)
        {
            return false;
        }
        let revision = self.next_revision.get() + 1;
        self.next_revision.set(revision);
        *snapshot = Some(Snapshot {
            frame,
            scope,
            revision,
            nodes,
        });
        self.pending.set(true);
        true
    }

    pub(super) fn deliver(&self, host: &Host, ui: &Dashboard, frame: Option<PreparedFrame>) {
        if !self.pending.get() {
            return;
        }
        let snapshot = self.snapshot.borrow();
        let Some(data) = snapshot
            .as_ref()
            .filter(|snapshot| Some(snapshot.frame) == frame)
        else {
            return;
        };
        if Scope::current(ui, data.frame).as_ref() != Some(&data.scope) {
            drop(snapshot);
            self.invalidate(host);
            return;
        }
        self.pending.set(false);
        host.accessibility_revision
            .store(data.revision, Ordering::Release);
        publish(
            host,
            self.generation.get(),
            data.frame.ticket,
            data.frame.locked,
            data.revision,
            self.scrolled.replace(false),
            &data.nodes,
        );
    }

    pub(super) fn perform(
        &self,
        host: &Host,
        ui: &Dashboard,
        frame: Option<PreparedFrame>,
        request: Request,
    ) {
        let Some(frame) =
            frame.filter(|frame| frame.ticket == request.ticket && frame.locked == request.locked)
        else {
            return;
        };
        if self.generation.get() != request.generation
            || !admits(host, request.revision, frame.locked)
        {
            return;
        }
        let Some(scope) = Scope::current(ui, frame) else {
            return;
        };
        if !self
            .snapshot
            .borrow()
            .as_ref()
            .is_some_and(|data| data.scope == scope && data.revision == request.revision)
        {
            return;
        }
        let panes = self.panes.borrow();
        if self
            .tree
            .perform(context(ui, &scope, &panes), request.id, request.command)
        {
            if matches!(request.command, 4 | 5) {
                self.scrolled.set(true);
            }
            if !frame.locked {
                crate::commands::config::privacy_touch(
                    crate::runtime::subscription_scheduler::now_ms(),
                );
            }
            self.tracked.set_dirty();
            ui.window().request_redraw();
        }
    }
}

fn context<'a>(
    ui: &'a Dashboard,
    scope: &Scope,
    panes: &'a [Rect],
) -> slint_accessibility::Context<'a> {
    slint_accessibility::Context {
        window: ui.window(),
        rtl: ui.get_rtl(),
        scope: scope.item_id(),
        panes,
        // AndroidNativeViewport already subtracts the IME from every pane.
        keyboard: Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        },
    }
}

#[derive(Serialize)]
struct Node {
    id: i32,
    bounds: [i32; 4],
    role: &'static str,
    flags: u8,
    scroll: u8,
    label: String,
    value: String,
    checked: Option<bool>,
    selected: bool,
    password: bool,
    editable: bool,
}

impl Node {
    fn from_entry(entry: slint_accessibility::Entry<'_>, scale: f32) -> Option<Self> {
        let item = entry.item;
        let role = match item.accessible_role() {
            Role::Text | Role::ListItem => "android.widget.TextView",
            Role::Image => "android.widget.ImageView",
            Role::TextInput => "android.widget.EditText",
            Role::Checkbox => "android.widget.CheckBox",
            Role::RadioButton => "android.widget.RadioButton",
            Role::Switch => "android.widget.Switch",
            Role::Combobox => "android.widget.Spinner",
            Role::ProgressIndicator => "android.widget.ProgressBar",
            Role::Slider => "android.widget.SeekBar",
            Role::Spinbox => "android.widget.NumberPicker",
            _ => "android.widget.Button",
        };
        let checked = item.accessible_string_property(Property::Checked);
        let checked = (checked.is_some()
            || matches!(
                item.accessible_role(),
                Role::Checkbox | Role::RadioButton | Role::Switch
            ))
        .then(|| checked.as_deref() == Some("true"));
        let editor = (item.accessible_role() == Role::TextInput)
            .then(|| find_exposed_text_input(item))
            .flatten();
        let input = editor.as_ref().map(|(_, input)| input.as_pin_ref());
        let frame = entry.frame;
        Some(Self {
            id: i32::try_from(entry.id).ok()?,
            bounds: [
                (frame.x * scale).floor() as i32,
                (frame.y * scale).floor() as i32,
                ((frame.x + frame.width) * scale).ceil() as i32,
                ((frame.y + frame.height) * scale).ceil() as i32,
            ],
            role,
            flags: entry.flags,
            scroll: entry.scroll,
            label: entry.label.to_owned(),
            value: entry.value.to_owned(),
            checked,
            selected: item
                .accessible_string_property(Property::ItemSelected)
                .as_deref()
                == Some("true"),
            password: input.is_some_and(|input| input.is_password()),
            editable: input.is_some_and(|input| !input.read_only()),
        })
    }
}

pub(super) fn requested(host: &Host) -> i64 {
    JavaVM::singleton()
        .and_then(|vm| {
            vm.attach_current_thread_for_scope(|env| {
                env.call_method(
                    &*host.activity,
                    jni_str!("accessibilityRequested"),
                    jni_sig!("()J"),
                    &[],
                )?
                .j()
            })
        })
        .unwrap_or_default()
}

fn publish(
    host: &Host,
    generation: i64,
    ticket: i64,
    locked: bool,
    revision: i64,
    scrolled: bool,
    nodes: &str,
) {
    let result = JavaVM::singleton().and_then(|vm| {
        vm.attach_current_thread_for_scope(|env| {
            let nodes = env.new_string(nodes)?;
            env.call_method(
                &*host.activity,
                jni_str!("onAccessibilitySnapshot"),
                jni_sig!("(JJZJZLjava/lang/String;)V"),
                &[
                    generation.into(),
                    ticket.into(),
                    locked.into(),
                    revision.into(),
                    scrolled.into(),
                    (&nodes).into(),
                ],
            )?;
            Ok(())
        })
    });
    if let Err(error) = result {
        log::debug!("Android accessibility publication failed: {error}");
    }
}

fn admits(host: &Host, revision: i64, locked: bool) -> bool {
    revision > 0
        && host.accessibility_revision.load(Ordering::Acquire) == revision
        && privacy_allows(locked)
}

#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeAccessibilityCurrent")]
pub fn current(
    mut env: EnvUnowned<'_>,
    activity: JObject<'_>,
    revision: i64,
    locked: sys::jboolean,
) -> sys::jboolean {
    env.with_env(|env| -> jni::errors::Result<sys::jboolean> {
        let Some(host) = active_host() else {
            return Ok(false);
        };
        Ok(admits(&host, revision, locked) && env.is_same_object(&*host.activity, &activity)?)
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

#[jni::jni_mangle("com.polaris2.app.PolarisNativeActivity", "nativeAccessibilityAction")]
pub fn action(
    mut env: EnvUnowned<'_>,
    activity: JObject<'_>,
    generation: i64,
    ticket: i64,
    locked: sys::jboolean,
    revision: i64,
    id: i32,
    command: i32,
) -> sys::jboolean {
    env.with_env(|env| -> jni::errors::Result<sys::jboolean> {
        let Some(host) = active_host() else {
            return Ok(false.into());
        };
        if !admits(&host, revision, locked)
            || id <= 0
            || !(0..=5).contains(&command)
            || !env.is_same_object(&*host.activity, &activity)?
        {
            return Ok(false.into());
        }
        host.accessibility_actions.lock().unwrap().push(Request {
            generation,
            ticket,
            locked,
            revision,
            id: id as u64,
            command: command as u8,
        });
        (host.wake)();
        Ok(true.into())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}
