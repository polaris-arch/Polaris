use super::{
    ime::{self, Edit, Session},
    mobile_settings::MobileSettings,
    viewport::{FrameOutcome, ViewportEpoch},
    ImeSnapshot, UIKitRect,
};
use i_slint_core::{
    animations::Instant,
    input::{InternalKeyEvent, KeyEventType, TouchPhase},
    item_tree::{ItemTreeRc, ItemTreeWeak},
    items::InputType,
    lengths::LogicalPoint,
    renderer::DrawOutcome,
    window::{InputMethodProperties, InputMethodRequest, WindowAdapterInternal, WindowInner},
    InternalToken, MotionPreference,
};
use i_slint_renderer_skia::{SkiaRenderer, SkiaSharedContext};
use polaris_application_ui::mobile_chrome::{
    bottom_dock, ios_side_dock, ChromeBacking, DockEdge, Rect,
};
use polaris_slint_desktop_surface::{
    pages, ApplicationPage, ChromeBox, Dashboard, MobileNavigation, NodeEditorAction,
};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, UiKitWindowHandle, WindowHandle,
};
use slint::platform::{
    Clipboard, EventLoopProxy, InternalEvent, Key, Platform, PlatformError, Renderer,
    WindowAdapter, WindowEvent, WindowEventDispatchResult,
};
use slint::{
    ComponentHandle, EventLoopError, LogicalPosition, LogicalSize, Model, PhysicalSize, Window,
};
use std::{
    cell::{Cell, RefCell},
    num::NonZeroUsize,
    ops::Range,
    ptr::NonNull,
    rc::Rc,
    sync::Arc,
    thread::{self, ThreadId},
};

pub(super) type Release = extern "C" fn(usize);
pub(super) type QueueMain = extern "C" fn(usize, extern "C" fn(usize));
pub(super) type CopyText = extern "C" fn(*const u8, usize);

const NODE_FORM_BACK_SCOPE: u8 = 12;
const APPLICATION_FORM_BACK_SCOPE: u8 = 13;
const RESOURCE_FORM_BACK_SCOPE: u8 = 14;
const TRAFFIC_RULE_FORM_BACK_SCOPE: u8 = 15;
const DNS_RULE_FORM_BACK_SCOPE: u8 = 16;
const ROUTING_PICKER_BACK_SCOPE: u8 = 17;

struct ViewAnchor {
    view: NonZeroUsize,
    owner: ThreadId,
    release: Release,
}

impl Drop for ViewAnchor {
    fn drop(&mut self) {
        (self.release)(self.view.get());
    }
}

impl HasWindowHandle for ViewAnchor {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        if self.owner != thread::current().id() {
            return Err(HandleError::Unavailable);
        }
        let ptr = NonNull::new(self.view.get() as *mut std::ffi::c_void)
            .ok_or(HandleError::Unavailable)?;
        // UIKit transferred one retain. The renderer borrows it for this handle.
        Ok(unsafe { WindowHandle::borrow_raw(UiKitWindowHandle::new(ptr).into()) })
    }
}

impl HasDisplayHandle for ViewAnchor {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::uikit())
    }
}

struct Adapter {
    renderer: SkiaRenderer,
    window: Window,
    view: Arc<ViewAnchor>,
    size: Cell<PhysicalSize>,
    redraw: Cell<bool>,
    window_active: Cell<bool>,
    preview_focus: Cell<Option<u64>>,
    ime: RefCell<Session<InputMethodProperties>>,
}

impl WindowAdapter for Adapter {
    fn window(&self) -> &Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn request_redraw(&self) {
        self.redraw.set(true);
    }

    fn internal(&self, _: InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

impl WindowAdapterInternal for Adapter {
    fn input_method_request(&self, request: InputMethodRequest) {
        if !self.window_active.get() {
            return;
        }
        let mut session = self.ime.borrow_mut();
        match request {
            InputMethodRequest::Enable(properties) => {
                self.preview_focus.set(None);
                session.begin(properties);
            }
            InputMethodRequest::Update(properties) => session.update(properties),
            InputMethodRequest::Disable => {
                self.preview_focus.set(None);
                session.end();
            }
            _ => {}
        }
    }
}

struct UIKitPlatform {
    queue_main: QueueMain,
    copy_text: CopyText,
}

thread_local! {
    static NEXT_ADAPTER: RefCell<Option<Rc<Adapter>>> = const { RefCell::new(None) };
    static INSTALLED: Cell<bool> = const { Cell::new(false) };
}

impl Platform for UIKitPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        NEXT_ADAPTER
            .with(|slot| slot.borrow_mut().take().map(|a| a as Rc<dyn WindowAdapter>))
            .ok_or_else(|| "UIKit has not supplied a content view".into())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(MainQueue(self.queue_main)))
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if clipboard == Clipboard::DefaultClipboard {
            (self.copy_text)(text.as_ptr(), text.len());
        }
    }
    // Slint's default empty read is intentional. UIKit's active text responder
    // receives text directly after a user Paste action and publishes the edit.
}

struct MainQueue(QueueMain);

impl EventLoopProxy for MainQueue {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        // UIKit owns the process event loop.
        Err(EventLoopError::NoEventLoopProvider)
    }

    fn invoke_from_event_loop(
        &self,
        event: Box<dyn FnOnce() + Send>,
    ) -> Result<(), EventLoopError> {
        extern "C" fn invoke(context: usize) {
            // QueueMain schedules this once on the UIKit main queue and transfers the box.
            let event = unsafe { Box::from_raw(context as *mut Box<dyn FnOnce() + Send>) };
            event();
        }
        (self.0)(Box::into_raw(Box::new(event)) as usize, invoke);
        Ok(())
    }
}

pub(super) struct NodeSheetHeader {
    pub title: slint::SharedString,
    pub can_close: bool,
    pub actions: Option<(slint::SharedString, slint::SharedString, bool)>,
}

pub(super) struct Surface {
    _binding: crate::slint_host::ApplicationBinding,
    mobile_settings: MobileSettings,
    dashboard: Dashboard,
    adapter: Rc<Adapter>,
    epoch: RefCell<ViewportEpoch>,
    last_picker: Cell<Option<(i32, bool, bool, bool)>>,
    picker_overlay: RefCell<Option<(i32, ItemTreeWeak)>>,
    layout: Cell<Option<super::Viewport>>,
    keyboard: Cell<UIKitRect>,
    accessibility: super::accessibility::Accessibility,
}

impl Surface {
    /// UIKit main thread only. The +1 retain on `view` is consumed on every path.
    pub(super) fn new(
        view: NonZeroUsize,
        release: Release,
        queue_main: QueueMain,
        copy_text: CopyText,
        bind: impl FnOnce(&Dashboard) -> Result<crate::slint_host::ApplicationBinding, String>,
    ) -> Result<Self, PlatformError> {
        let view = Arc::new(ViewAnchor {
            view,
            owner: thread::current().id(),
            release,
        });
        INSTALLED.with(|installed| -> Result<(), PlatformError> {
            if !installed.get() {
                slint::platform::set_platform(Box::new(UIKitPlatform {
                    queue_main,
                    copy_text,
                }))
                .map_err(|error| PlatformError::from(error.to_string()))?;
                // Fontique skips Apple's hvgl fonts. Keep the system text face first
                // and make Han glyphs available to every scene before its first layout.
                use slint::fontique_012::{fontique, shared_collection};
                let mut fonts = shared_collection();
                let han =
                    include_bytes!("../../../assets/typography/polaris-han/PolarisHan-Regular.otf");
                let families =
                    fonts.register_fonts(fontique::Blob::new(Arc::new(han.as_slice())), None);
                fonts.append_fallbacks(
                    fontique::FallbackKey::new(fontique::Script::from_bytes(*b"Hani"), None),
                    families.iter().map(|(id, _)| *id),
                );
                installed.set(true);
            }
            Ok(())
        })?;
        let adapter = Rc::new_cyclic(|weak: &std::rc::Weak<Adapter>| Adapter {
            renderer: SkiaRenderer::default_metal(&SkiaSharedContext::default()),
            window: Window::new(weak.clone()),
            view,
            size: Cell::new(PhysicalSize::new(0, 0)),
            redraw: Cell::new(true),
            window_active: Cell::new(false),
            preview_focus: Cell::new(None),
            ime: RefCell::new(Session::default()),
        });
        NEXT_ADAPTER.with(|slot| slot.borrow_mut().replace(adapter.clone()));
        let dashboard = Dashboard::new();
        NEXT_ADAPTER.with(|slot| slot.borrow_mut().take());
        let dashboard = dashboard?;
        dashboard.set_external_navigation(true);
        polaris_slint_desktop_surface::picker_exit::install_with_observer(
            &dashboard,
            |session, sheet| {
                if log::max_level() >= log::LevelFilter::Debug
                    && crate::logging::session_diagnostic_enabled()
                {
                    super::with_surface(super::active_attachment(), |surface| {
                        surface
                            .picker_overlay
                            .replace(Some((session, ItemTreeRc::downgrade(sheet))));
                    });
                }
            },
        );
        dashboard.set_routing_editor_covers_tabs(true);
        // Include the chip border in both axes, including wrapped lines.
        dashboard.set_dense_priority_chips(false);
        dashboard.set_language(i32::from(super::polaris_ios_language()));
        dashboard.apply_privacy_cover(true);
        let binding = bind(&dashboard).map_err(PlatformError::from)?;
        let mobile_settings = MobileSettings::bind(&dashboard);
        super::vpn_recovery::bind(&dashboard);
        super::update::bind(&dashboard);
        dashboard.show()?;
        Ok(Self {
            _binding: binding,
            mobile_settings,
            dashboard,
            adapter,
            epoch: RefCell::new(ViewportEpoch::default()),
            last_picker: Cell::default(),
            picker_overlay: RefCell::default(),
            layout: Cell::new(None),
            keyboard: Cell::new(UIKitRect::default()),
            accessibility: Default::default(),
        })
    }

    pub(super) fn mount(
        &self,
        epoch: u64,
        mut viewport: super::Viewport,
    ) -> Result<(), PlatformError> {
        let super::Viewport {
            width,
            height,
            scale,
            ..
        } = viewport;
        if ![width, height, scale]
            .into_iter()
            .all(|v| v.is_finite() && v > 0.0)
        {
            return Err("invalid UIKit geometry".into());
        }
        let physical = PhysicalSize::new(
            (width * scale).round() as u32,
            (height * scale).round() as u32,
        );
        if physical.width == 0 || physical.height == 0 {
            return Err("empty UIKit surface".into());
        }
        let reuse_surface = {
            let mut current = self.epoch.borrow_mut();
            let mounted = current.mounted_epoch().is_some();
            if !current.begin(epoch) {
                return Err("stale UIKit geometry".into());
            }
            mounted
        };
        let result = (|| {
            // Rebinding a live layer drops Skia's text measurement dependencies.
            // Resized below updates the drawable without losing those bindings.
            if reuse_surface {
                self.adapter
                    .window
                    .dispatch_event(WindowEvent::PointerExited);
                self.set_network_card_actions(false);
            } else {
                self.adapter.renderer.set_window_handle(
                    self.adapter.view.clone(),
                    self.adapter.view.clone(),
                    physical,
                    None,
                    false,
                )?;
            }
            self.adapter.size.set(physical);
            self.adapter
                .window
                .dispatch_event_with_result(WindowEvent::ScaleFactorChanged {
                    scale_factor: scale,
                })?;
            self.adapter
                .window
                .dispatch_event_with_result(WindowEvent::Resized {
                    size: LogicalSize::new(width, height),
                })?;
            // The safe touch pane still includes the capsule and its action;
            // only the reading bounds need to reserve the chrome's strip.
            let mut fades = viewport.fades();
            let dock = if viewport.compact_dock {
                let safe = viewport.body.area();
                match viewport.rail_side {
                    side @ (-1 | 1) => {
                        let edge = if side < 0 {
                            DockEdge::Left
                        } else {
                            DockEdge::Right
                        };
                        ios_side_dock(safe, edge).map(|(reading, dock)| {
                            viewport.body.x = reading.x;
                            viewport.body.width = reading.width;
                            fades = fades.map(|fade| {
                                fade.map(|rect| Rect {
                                    x: reading.x,
                                    width: reading.width,
                                    ..rect
                                })
                            });
                            (edge, safe, dock)
                        })
                    }
                    _ => {
                        let (bounds, dock) = bottom_dock(safe, true, 0.0);
                        viewport.body.height -= dock.height;
                        viewport.scroll_bottom += dock.height;
                        fades = viewport.fades();
                        Some((DockEdge::Bottom, bounds, dock))
                    }
                }
            } else {
                None
            };
            if let Some((edge, bounds, dock)) = dock {
                let backing = if viewport.blur {
                    ChromeBacking::RealBackdrop
                } else {
                    ChromeBacking::SolidCurrentToken
                };
                pages::set_mobile_navigation(
                    &self.dashboard,
                    edge,
                    bounds,
                    dock,
                    !viewport.left_to_right,
                    backing,
                    fades,
                )
                .map_err(|_| PlatformError::from("invalid iOS dock"))?;
            } else {
                let [top_fade, bottom_fade] = fades.map(|fade| {
                    fade.map(|r| ChromeBox {
                        x: r.x,
                        y: r.y,
                        w: r.width,
                        h: r.height,
                    })
                    .unwrap_or_default()
                });
                self.dashboard.set_mobile_navigation(MobileNavigation {
                    top_fade,
                    bottom_fade,
                    backdrop: viewport.blur,
                    // A modal covers the tab bar, but keeps the home indicator clear.
                    bounds: ChromeBox {
                        x: 0.0,
                        y: 0.0,
                        w: width,
                        h: (height - viewport.safe_bottom).max(0.0),
                    },
                    ..Default::default()
                });
            }
            self.dashboard.set_system_bottom_inset(viewport.safe_bottom);
            self.dashboard
                .set_native_rail_side(if viewport.compact_dock && dock.is_none() {
                    0
                } else {
                    viewport.rail_side.into()
                });
            self.dashboard
                .set_ios_inner_portrait(viewport.inner_portrait);
            self.dashboard.set_viewport(viewport.application());
            let card = viewport.network_card;
            let card = ChromeBox {
                x: card.x,
                y: card.y,
                w: card.width,
                h: card.height,
            };
            self.dashboard.set_network_card_pane(card.clone());
            self.dashboard
                .set_tabletop_action_pane(if viewport.tabletop {
                    card
                } else {
                    ChromeBox::default()
                });
            self.update_home_layout(viewport);

            Ok(())
        })();
        if result.is_ok() {
            self.epoch.borrow_mut().mount(epoch);
            self.adapter.redraw.set(true);
        } else {
            self.adapter.size.set(PhysicalSize::new(0, 0));
            let _ = self.adapter.renderer.suspend();
        }
        result
    }

    fn picker_state(&self) -> (i32, bool, bool, bool) {
        (
            self.dashboard.get_home_picker_session(),
            self.dashboard.get_home_picker_open(),
            self.dashboard.get_home_picker_exiting(),
            self.dashboard.get_node_sheet_hosted(),
        )
    }

    pub(super) fn render_memory(&self, id: u64) -> String {
        use std::fmt::Write;
        #[repr(C)]
        #[derive(Default)]
        struct RenderMemory {
            metal_allocated_bytes: u64,
            metal_available: bool,
            sheet_phase: u8,
            sheet_page: i32,
            page_container: bool,
            page_snapshot: bool,
            transition_picture: bool,
            exit_picture: bool,
        }
        extern "C" {
            fn polaris_ios_render_memory(attachment: u64, reading: *mut RenderMemory) -> bool;
        }

        let (session, open, exiting, hosted) = self.picker_state();
        let epoch = self.epoch.borrow().mounted_epoch().unwrap_or_default();
        let mut line = format!(
            "surface_epoch={epoch} picker_session={session} picker_open={open} picker_exiting={exiting} sheet_hosted={hosted}"
        );
        let popups = WindowInner::from_pub(&self.adapter.window)
            .active_popups()
            .len();
        let _ = write!(
            line,
            " active_popups={popups} thread_fused_scrims={}",
            SkiaRenderer::fused_scrims_on_thread()
        );
        // The timer and UIKit snapshot do not describe ownership of the Slint
        // overlay. Report the observed session even if another picker opened.
        if let Some((observed, tree)) = self.picker_overlay.borrow_mut().as_mut() {
            let alive = tree.upgrade().is_some();
            if !alive {
                *tree = ItemTreeWeak::default();
            }
            let _ = write!(
                line,
                " picker_overlay_session={observed} picker_overlay_alive={alive}"
            );
        }
        let mut host = RenderMemory::default();
        // SAFETY: Surface is UIKit-thread-only. The host verifies the attachment
        // and writes a value synchronously without retaining the pointer.
        let available = unsafe { polaris_ios_render_memory(id, &mut host) };
        let _ = write!(line, " ui_host={available}");
        if available {
            let phase = match host.sheet_phase {
                0 => "none",
                1 => "pending",
                2 => "presenting",
                3 => "presented",
                4 => "dismissing",
                _ => "unknown",
            };
            let _ = write!(
                line,
                " ui_sheet={phase} ui_page={} ui_page_container={} ui_page_snapshot={} ui_transition_picture={} ui_exit_picture={}",
                host.sheet_page, host.page_container, host.page_snapshot, host.transition_picture, host.exit_picture
            );
            if host.metal_available {
                let _ = write!(line, " metal_allocated_b={}", host.metal_allocated_bytes);
            }
        }
        if let Some((count, bytes, purgeable)) = self.adapter.renderer.metal_cache_usage() {
            let _ = write!(
                line,
                " skia_budgeted_count={count} skia_budgeted_b={bytes} skia_purgeable_b={purgeable}"
            );
        } else {
            line.push_str(" skia_cache=unavailable");
        }
        line
    }

    pub(super) fn retire(&self, epoch: u64) {
        if self.epoch.borrow_mut().retire(epoch) {
            self.layout.set(None);
            self.dashboard.set_network_card_pane(Default::default());
            self.dashboard.set_tabletop_action_pane(Default::default());
            self.set_network_card_actions(false);
            self.adapter
                .window
                .dispatch_event(WindowEvent::PointerExited);

            self.adapter.size.set(PhysicalSize::new(0, 0));
            if let Err(error) = self.adapter.renderer.suspend() {
                log::warn!("Could not release Polaris iOS Metal surface: {error}");
            }
        }
    }

    pub(super) fn frame(&self, epoch: u64, node_backdrop: bool) -> FrameOutcome {
        if !self.epoch.borrow().current(epoch) {
            return FrameOutcome::Unavailable;
        }
        if super::polaris_ios_privacy_locked() && !self.dashboard.get_privacy_covered() {
            self.present_privacy(0, "", "");
        }
        self.mobile_settings.refresh(&self.dashboard);
        slint::platform::update_timers_and_animations();
        if !self.adapter.redraw.replace(false)
            && !node_backdrop
            && !self.adapter.window.has_active_animations()
        {
            return FrameOutcome::Skipped;
        }
        // This is a paint-only pass. The editor stays mounted with its original focus and draft.
        if node_backdrop {
            self.dashboard.set_node_sheet_backdrop(true);
        }
        let rendered = self.adapter.renderer.render();
        if node_backdrop {
            self.dashboard.set_node_sheet_backdrop(false);
            self.adapter.redraw.set(true);
        }
        let outcome = match rendered {
            Ok(DrawOutcome::Success) => FrameOutcome::Submitted,
            Ok(DrawOutcome::Skipped) => FrameOutcome::Skipped,
            Ok(DrawOutcome::Timeout) => FrameOutcome::Timeout,
            Ok(DrawOutcome::Occluded) => FrameOutcome::Occluded,
            Err(error) => {
                log::warn!("Polaris iOS Metal frame failed: {error}");
                FrameOutcome::Error
            }
        };
        if matches!(
            outcome,
            FrameOutcome::Occluded | FrameOutcome::Timeout | FrameOutcome::Skipped
        ) {
            self.adapter.redraw.set(true);
        }
        let outcome = self.epoch.borrow_mut().record(epoch, outcome);
        // The input popup can be gone while its 240 ms exit overlay is still drawn.
        // Observe submitted transitions after rendering, without forcing another frame.
        if outcome == FrameOutcome::Submitted && log::max_level() >= log::LevelFilter::Debug {
            let state = self.picker_state();
            if self.last_picker.replace(Some(state)) != Some(state) {
                crate::logging::memory::record_ios_scene(
                    super::active_attachment(),
                    "picker_submitted",
                );
            }
        }
        outcome
    }

    fn update_home_layout(&self, viewport: super::Viewport) {
        match pages::set_mobile_home_layout(&self.dashboard, viewport.home(), viewport.text_scale) {
            Ok(()) => self.layout.set(Some(viewport)),
            Err(error) => {
                self.layout.set(None);
                log::warn!("Polaris iOS Home geometry unavailable: {error:?}");
            }
        }
    }

    pub(super) fn set_reduced_motion(&self, reduced: bool) {
        self.dashboard.set_reduced_motion(reduced);
        WindowInner::from_pub(&self.adapter.window)
            .context()
            .set_motion_preference(if reduced {
                MotionPreference::Reduced
            } else {
                MotionPreference::NoPreference
            });
    }

    pub(super) fn set_window_active(&self, active: bool) {
        if self.adapter.window_active.replace(active) != active {
            if !active {
                self.adapter
                    .window
                    .dispatch_event(WindowEvent::PointerExited);
                self.adapter.preview_focus.set(None);
                self.adapter.ime.borrow_mut().end();
            }
            self.adapter
                .window
                .dispatch_event(WindowEvent::WindowActiveChanged(active));
        }
    }

    pub(super) fn set_keyboard(&self, rect: UIKitRect) {
        if self.keyboard.replace(rect) != rect {
            self.dashboard.set_mobile_keyboard_occlusion(ChromeBox {
                x: rect.x,
                y: rect.y,
                w: rect.width,
                h: rect.height,
            });
            self.adapter.window.set_virtual_keyboard(
                LogicalPosition::new(rect.x, rect.y),
                LogicalSize::new(rect.width, rect.height),
                InternalToken,
            );
        }
    }

    pub(super) fn input_method_snapshot(&self, after: u64, receive: impl FnOnce(ImeSnapshot)) {
        // The callback borrows the bytes for the duration of this call. Clone
        // the shared text handle and release the RefCell before calling UIKit.
        let (revision, current) = {
            let state = self.adapter.ime.borrow();
            if state.revision == after {
                return;
            }
            (state.revision, state.current.clone())
        };
        let Some((focus, properties)) = current else {
            receive(ImeSnapshot::disabled(revision));
            return;
        };
        let text = properties.text.as_str();
        let cursor = ime::utf16_offset(text, properties.cursor_position);
        let anchor = ime::utf16_offset(
            text,
            properties
                .anchor_position
                .unwrap_or(properties.cursor_position),
        );
        let (Some(cursor), Some(anchor)) = (cursor, anchor) else {
            return;
        };
        receive(ImeSnapshot {
            revision,
            focus,
            text: text.as_ptr(),
            length: text.len(),
            start: cursor.min(anchor),
            end: cursor.max(anchor),
            caret: UIKitRect {
                x: properties.cursor_rect_origin.x,
                y: properties.cursor_rect_origin.y,
                width: properties.cursor_rect_size.width,
                height: properties.cursor_rect_size.height,
            },
            kind: match properties.input_type {
                InputType::Password => 1,
                InputType::Number => 2,
                InputType::Decimal => 3,
                InputType::Search => 4,
                _ => 0,
            },
            single_line: properties.single_line,
        });
    }

    pub(super) fn ime_edit(
        &self,
        focus: u64,
        text: &str,
        selection: Range<usize>,
        marked: Option<Range<usize>>,
    ) -> bool {
        let Some(properties) = self.adapter.ime.borrow().get(focus).cloned() else {
            return false;
        };
        let Some(edit) = ime::translate(
            properties.text.as_str(),
            properties.cursor_position,
            text,
            selection,
            marked,
        ) else {
            return false;
        };

        match edit {
            Edit::Preview {
                marked,
                selection,
                caret,
            } => {
                let accepted = self.dispatch_input(InternalKeyEvent {
                    event_type: KeyEventType::UpdateComposition,
                    preedit_text: marked.into(),
                    preedit_selection: (!marked.is_empty()).then_some(selection),
                    cursor_position: caret
                        .filter(|offset| *offset as usize != properties.cursor_position),
                    ..Default::default()
                });
                if accepted && self.adapter.ime.borrow().get(focus).is_some() {
                    self.adapter
                        .preview_focus
                        .set((!marked.is_empty()).then_some(focus));
                }
                accepted
            }
            Edit::Commit {
                replacement,
                selection,
            } => {
                let anchor = properties
                    .anchor_position
                    .unwrap_or(properties.cursor_position);
                let cursor = properties.cursor_position;
                let same_selection = selection.start as usize == anchor.min(cursor)
                    && selection.end as usize == anchor.max(cursor);
                if replacement.is_none()
                    && same_selection
                    && self.adapter.preview_focus.get() != Some(focus)
                {
                    return true;
                }
                let mut event = InternalKeyEvent {
                    event_type: KeyEventType::CommitComposition,
                    cursor_position: Some(selection.end),
                    anchor_position: Some(selection.start),
                    ..Default::default()
                };
                let mut deleting = false;
                if let Some((range, text)) = replacement {
                    deleting = text.is_empty();
                    event.replacement_range = Some(range);
                    event.key_event.text = text.into();
                    if deleting {
                        // Slint 1.19 only emits edited() for a deletion when
                        // the deletion event does not carry a final cursor.
                        event.cursor_position = None;
                        event.anchor_position = None;
                    }
                }
                let accepted = self.dispatch_input(event);
                if accepted && self.adapter.ime.borrow().get(focus).is_some() {
                    self.adapter.preview_focus.set(None);
                    if deleting {
                        self.dispatch_input(InternalKeyEvent {
                            event_type: KeyEventType::CommitComposition,
                            cursor_position: Some(selection.end),
                            anchor_position: Some(selection.start),
                            ..Default::default()
                        });
                    }
                }
                accepted
            }
        }
    }

    fn dispatch_input(&self, key: InternalKeyEvent) -> bool {
        matches!(
            self.adapter
                .window
                .dispatch_event_with_result(WindowEvent::internal(key)),
            Ok(WindowEventDispatchResult::Accepted)
        )
    }

    pub(super) fn ime_return(&self, focus: u64) {
        if self.adapter.ime.borrow().get(focus).is_some() {
            self.adapter.window.dispatch_event(WindowEvent::KeyPressed {
                text: Key::Return.into(),
            });
            self.adapter
                .window
                .dispatch_event(WindowEvent::KeyReleased {
                    text: Key::Return.into(),
                });
        }
    }

    pub(super) fn ime_dismiss(&self, focus: u64) {
        if self.adapter.ime.borrow().get(focus).is_some() {
            self.adapter.preview_focus.set(None);
            self.adapter.ime.borrow_mut().end();
            self.dispatch_input(InternalKeyEvent {
                event_type: KeyEventType::UpdateComposition,
                ..Default::default()
            });
        }
    }

    pub(super) fn hardware_key(&self, epoch: u64, code: u8) -> bool {
        if !self.can_input(epoch) {
            return false;
        }
        let key = match code {
            0 => Key::Tab,
            1 => Key::Backtab,
            2 => Key::LeftArrow,
            3 => Key::RightArrow,
            4 => Key::UpArrow,
            5 => Key::DownArrow,
            6 => Key::Return,
            7 => Key::Space,
            8 => Key::Escape,
            _ => return false,
        };
        let handled = self
            .adapter
            .window
            .dispatch_event_with_result(WindowEvent::KeyPressed { text: key.into() });
        self.adapter
            .window
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        matches!(handled, Ok(WindowEventDispatchResult::Accepted))
            || (code == 8
                && (self.dashboard.get_network_scene_card_open()
                    || self.dashboard.get_quick_actions_open())
                && self.dashboard.invoke_application_back())
    }

    pub(super) fn accessible_elements(
        &self,
        epoch: u64,
        receive: impl FnMut(super::accessibility::Element),
    ) {
        self.with_accessibility(epoch, |context| self.accessibility.visit(context, receive));
    }

    pub(super) fn accessible_action(&self, epoch: u64, node: u64, action: u8) -> bool {
        self.with_accessibility(epoch, |context| {
            self.accessibility.perform(context, node, action)
        })
        .unwrap_or(false)
    }

    fn with_accessibility<T>(
        &self,
        epoch: u64,
        run: impl FnOnce(super::accessibility::Context<'_>) -> T,
    ) -> Option<T> {
        if !self.can_input(epoch) {
            return None;
        }
        let privacy = self.dashboard.get_privacy_covered();
        if super::polaris_ios_privacy_locked() && !privacy {
            return None;
        }
        let scope = if privacy {
            Some("polaris.privacy")
        } else if !self.dashboard.get_vpn_auth().ticket.is_empty() {
            Some("polaris.vpn-auth")
        } else if self.dashboard.get_pending_model().open {
            Some("polaris.pending-review")
        } else if self.dashboard.get_node_sheet_available() {
            Some("polaris.node-editor")
        } else if self.dashboard.get_quick_actions_open() {
            Some("polaris.page-tools")
        } else if self.dashboard.get_page() == ApplicationPage::Routing
            && self.dashboard.get_routing_form_open()
        {
            Some("polaris.routing-entity")
        } else {
            None
        };
        let viewport = self.layout.get()?;
        let book = [viewport.book_first, viewport.book_second];
        let tabletop = [viewport.tabletop_home, viewport.network_card];
        let mut body = viewport.body;
        // Include the side strip or bottom row that was reserved out of the
        // reading pane. The touch surface already includes those controls.
        if scope == Some("polaris.node-editor") && !viewport.folded {
            body.height = viewport.height - viewport.safe_bottom - body.y;
        } else if viewport.compact_dock {
            let navigation = self.dashboard.get_mobile_navigation();
            let bounds = navigation.bounds;
            if viewport.rail_side != 0 && navigation.mounted {
                body.x = bounds.x;
                body.width = bounds.w;
            }
            body.height = bounds.y + bounds.h - body.y;
        }
        // Page tools can open beside the rail, opposite the reading pane.
        // The scope still limits both traversal and actions to the menu.
        let panes = if scope == Some("polaris.routing-entity")
            && self.dashboard.get_network_scene_card_open()
        {
            std::slice::from_ref(&viewport.network_card)
        } else if self.dashboard.get_page() == ApplicationPage::Home
            && viewport.tabletop_home.height > 0.0
            && viewport.tabletop_home.width > 0.0
        {
            &tabletop[..]
        } else if (scope == Some("polaris.page-tools")
            || (scope.is_none() && self.dashboard.get_book_content()))
            && book
                .iter()
                .all(|pane| pane.width > 0.0 && pane.height > 0.0)
        {
            &book[..]
        } else {
            std::slice::from_ref(&body)
        };
        Some(run(super::accessibility::Context {
            window: &self.adapter.window,
            scope,
            panes,
            keyboard: self.keyboard.get(),
        }))
    }

    pub(super) fn touch(&self, epoch: u64, phase: u8, x: f32, y: f32, sample_age: f64) -> bool {
        if !self.can_input(epoch) || !x.is_finite() || !y.is_finite() {
            return false;
        }
        let keyboard = self.keyboard.get();
        if ime::keyboard_blocks_touch(
            [keyboard.x, keyboard.y, keyboard.width, keyboard.height],
            phase,
            x,
            y,
        ) {
            if phase != 0 {
                self.adapter
                    .window
                    .dispatch_event(WindowEvent::PointerExited);
            }
            return false;
        }
        let window = &self.adapter.window;
        let phase = match phase {
            0 => TouchPhase::Started,
            1 => TouchPhase::Moved,
            2 => TouchPhase::Ended,
            3 => TouchPhase::Cancelled,
            _ => return false,
        };
        let now = Instant::now(WindowInner::from_pub(window).context());
        let age = std::time::Duration::try_from_secs_f64(sample_age).unwrap_or_default();
        window
            .dispatch_event_with_result(WindowEvent::internal(InternalEvent::Touch {
                // TouchView owns one primary contact. Ended also clears hover.
                id: 0,
                phase,
                position: LogicalPoint::new(x, y),
                event_time: Some(now - age),
                history: Default::default(),
            }))
            .is_ok()
    }

    fn can_input(&self, epoch: u64) -> bool {
        self.epoch
            .borrow()
            .can_input(epoch, self.adapter.window_active.get())
    }

    pub(super) fn selected_page(&self) -> ApplicationPage {
        self.dashboard.get_page()
    }

    pub(super) fn show_quick_connect_failure(&self, message: &str) {
        if self.selected_page() == ApplicationPage::Home && !self.dashboard.get_privacy_covered() {
            self.dashboard.set_action_feedback(message.into());
        }
    }

    pub(super) fn destination_allowed(&self) -> bool {
        self.dashboard.get_mobile_tab_allowed()
    }

    pub(super) fn navigate(&self, page: ApplicationPage) {
        if self.destination_allowed() && page != self.dashboard.get_page() {
            self.adapter.ime.borrow_mut().end();
            self.dashboard.invoke_navigate_main(page);
        }
    }

    pub(super) fn reselect_destination(&self, page: ApplicationPage) {
        let destination = match self.selected_page() {
            ApplicationPage::About | ApplicationPage::Update => ApplicationPage::Settings,
            ApplicationPage::Logs => ApplicationPage::Connections,
            current => current,
        };
        if page == destination && self.destination_allowed() {
            self.dashboard.invoke_scroll_destination_to_top();
        }
    }

    pub(super) fn set_home_tab_error(&self, ui: &Dashboard, error: bool) {
        if std::ptr::eq(ui.window(), self.dashboard.window())
            && ui.get_mobile_home_tab_fault() != error
        {
            ui.set_mobile_home_tab_fault(error);
            self.adapter.redraw.set(true);
        }
    }

    pub(super) fn home_tab_badge(&self) -> u8 {
        if self.dashboard.get_privacy_covered() {
            return 0;
        }
        match self.dashboard.get_home().phase {
            3 => 1,
            0 | 1
                if self.dashboard.get_mobile_home_tab_fault()
                    && self.selected_page() != ApplicationPage::Home =>
            {
                2
            }
            _ => 0,
        }
    }

    pub(super) fn set_activity_paging(&self, visible: bool) {
        if self.dashboard.get_external_activity_paging() != visible {
            self.dashboard.set_external_activity_paging(visible);
        }
    }

    pub(super) fn set_pending_close(&self, ticket: &str) -> bool {
        let admitted = super::page_menu::pending_close_is_current(&self.dashboard, ticket);
        let ticket = if admitted { ticket } else { "" };
        if self.dashboard.get_external_pending_close_ticket().as_str() != ticket {
            self.dashboard
                .set_external_pending_close_ticket(ticket.into());
        }
        admitted
    }

    pub(super) fn set_network_card_actions(&self, visible: bool) -> bool {
        let active = visible && self.dashboard.get_network_scene_card_command();
        if self.dashboard.get_external_network_card_actions() != active {
            self.dashboard.set_external_network_card_actions(active);
        }
        active
    }

    pub(super) fn network_card_open(&self) -> bool {
        self.dashboard.get_network_scene_card_open()
    }

    pub(super) fn node_sheet_height(&self) -> f32 {
        if super::polaris_ios_privacy_locked() {
            return 0.0;
        }
        self.dashboard.get_node_sheet_height()
    }

    pub(super) fn picker_title(&self) -> slint::SharedString {
        self.dashboard.get_home_node_controls().picker_title
    }

    pub(super) fn node_sheet_header(&self) -> Option<NodeSheetHeader> {
        if super::polaris_ios_privacy_locked() {
            return None;
        }
        let ui = &self.dashboard;
        let model = ui.get_node_editor_model();
        let actions = if ui.get_node_sheet_native_form() {
            let save = model.controls.row_data(0)?;
            Some((
                model.close_label,
                save.label,
                ui.get_node_sheet_form_can_save(),
            ))
        } else if ui.get_node_sheet_native_menu() {
            None
        } else {
            return None;
        };
        Some(NodeSheetHeader {
            title: model.heading,
            can_close: !model.busy,
            actions,
        })
    }

    pub(super) fn set_node_sheet(
        &self,
        hosted: bool,
        native_header: bool,
        native_form_header: bool,
    ) {
        if self.dashboard.get_node_sheet_hosted() != hosted {
            self.dashboard.set_node_sheet_hosted(hosted);
        }
        let native_header = hosted && native_header && self.dashboard.get_node_sheet_native_menu();
        if self.dashboard.get_node_sheet_native_header() != native_header {
            self.dashboard.set_node_sheet_native_header(native_header);
        }
        let native_form_header =
            hosted && native_form_header && self.dashboard.get_node_sheet_native_form();
        if self.dashboard.get_node_sheet_native_form_header() != native_form_header {
            self.dashboard
                .set_node_sheet_native_form_header(native_form_header);
        }
    }

    pub(super) fn save_node_sheet(&self) -> bool {
        if super::polaris_ios_privacy_locked() {
            return false;
        }
        let window = WindowInner::from_pub(&self.adapter.window);
        if !window.active_popups().is_empty() {
            window.close_top_popup();
            return false;
        }
        self.dashboard.invoke_save_native_node_form()
    }

    pub(super) fn cancel_node_sheet(&self) -> bool {
        if super::polaris_ios_privacy_locked() || !self.dashboard.get_node_sheet_active() {
            return false;
        }
        if crate::slint_host::dismiss_mobile_popup(&self.dashboard) {
            return true;
        }
        if self.dashboard.get_page() == ApplicationPage::Routing {
            return self.dashboard.invoke_application_back();
        }
        self.dashboard.invoke_escape_node_dialog()
    }

    pub(super) fn has_page_menu(&self) -> bool {
        super::page_menu::available(&self.dashboard)
    }

    pub(super) fn toggle_page_tools(&self) -> bool {
        let ui = &self.dashboard;
        if !self.destination_allowed() || ui.get_connection_details_open() {
            return false;
        }
        let settings = if ui.get_settings_open() && !ui.get_mobile_settings_pushed() {
            super::mobile_settings::system_settings_title(super::polaris_ios_language()).into()
        } else if self.has_page_menu() {
            Default::default()
        } else {
            return false;
        };
        ui.invoke_toggle_page_tools(settings)
    }

    pub(super) fn set_page_menu(&self, anchor: UIKitRect) -> bool {
        let ui = &self.dashboard;
        let visible =
            !ui.get_mobile_navigation().mounted && anchor.width > 0.0 && anchor.height > 0.0;
        let launcher = if visible {
            ChromeBox {
                x: anchor.x,
                y: anchor.y,
                w: anchor.width,
                h: anchor.height,
            }
        } else {
            ChromeBox::default()
        };
        if ui.get_native_launcher() != launcher {
            ui.set_native_launcher(launcher);
        }
        let home = visible && ui.get_page() == ApplicationPage::Home;
        let routing = visible && ui.get_page() == ApplicationPage::Routing;
        // Hiding the launcher for its editor must not reinsert the inline
        // controls into the list underneath the sheet.
        let nodes = ui.get_page() == ApplicationPage::Nodes
            && (visible || (ui.get_external_node_tools() && ui.get_node_editor_model().open));
        if ui.get_external_node_tools() != nodes {
            ui.set_external_node_tools(nodes);
        }
        if ui.get_external_home_routing() != home {
            ui.set_external_home_routing(home);
            self.adapter.redraw.set(true);
        }
        if ui.get_external_routing_add() != routing {
            ui.set_external_routing_add(routing);
        }
        visible
    }

    pub(super) fn page_menu(&self, lang: crate::i18n::Lang) -> Option<String> {
        super::page_menu::snapshot(&self.dashboard, lang)
    }

    pub(super) fn perform_page_menu(&self, encoded: &str) -> bool {
        super::page_menu::perform(&self.dashboard, encoded)
    }

    pub(super) fn has_settings_back(&self) -> bool {
        self.settings_back_scope() != 0
    }

    pub(super) fn set_settings_back(&self, visible: bool) {
        if self.dashboard.get_external_settings_back() != visible {
            self.dashboard.set_external_settings_back(visible);
        }
    }

    pub(super) fn settings_back(&self) -> bool {
        self.detail_back(self.settings_back_scope())
    }

    fn settings_back_scope(&self) -> u8 {
        if !self.dashboard.get_mobile_settings_pushed()
            || !self.destination_allowed()
            || self.dashboard.get_privacy_covered()
            || self.dashboard.get_mobile_system_settings_editor().active
        {
            return 0;
        }
        use polaris_slint_desktop_surface::SettingsPane;
        match self.dashboard.get_selected_setting() {
            SettingsPane::About => 1,
            SettingsPane::Update => 2,
            SettingsPane::Backup => {
                let backup = self.dashboard.get_backup_data();
                if backup.busy || backup.preview || backup.confirming {
                    0
                } else {
                    3
                }
            }
            // Scopes 4–6 belong to routing editors. A drag starting in one setting
            // must never pop a different setting after a navigation or layout change.
            SettingsPane::General => 7,
            SettingsPane::Display => 8,
            SettingsPane::Network => 9,
            SettingsPane::Dns => 10,
            SettingsPane::Tun => 11,
            _ => 0,
        }
    }

    pub(super) fn detail_back_scope(&self) -> u8 {
        use polaris_slint_desktop_surface::{RoutingEntityKind, RoutingSection};

        if self.dashboard.get_routing_picker_edge_back_allowed() {
            ROUTING_PICKER_BACK_SCOPE
        } else if self.dashboard.get_routing_entity_edge_back_allowed() {
            match self.dashboard.get_routing_entity_draft().kind {
                RoutingEntityKind::Network => 4,
                RoutingEntityKind::DnsServer => 5,
                RoutingEntityKind::DnsGroup => 6,
                RoutingEntityKind::Application => APPLICATION_FORM_BACK_SCOPE,
                RoutingEntityKind::Resource => RESOURCE_FORM_BACK_SCOPE,
                _ => 0,
            }
        } else if self.dashboard.get_routing_rule_edge_back_allowed() {
            match self.dashboard.get_routing_rule_draft().section {
                RoutingSection::Traffic => TRAFFIC_RULE_FORM_BACK_SCOPE,
                RoutingSection::Dns => DNS_RULE_FORM_BACK_SCOPE,
                _ => 0,
            }
        } else if self.node_form_back_allowed() {
            NODE_FORM_BACK_SCOPE
        } else {
            self.settings_back_scope()
        }
    }

    fn node_form_back_allowed(&self) -> bool {
        let ui = &self.dashboard;
        if ui.get_page() != ApplicationPage::Nodes
            || ui.get_privacy_covered()
            || ui.get_pending_model().open
            || !ui.get_vpn_auth().ticket.is_empty()
            || ui.get_taildrop_open()
        {
            return false;
        }
        let editor = ui.get_node_editor_model();
        // Ordinary node forms expose Save. Menus and the nested discard confirmation do not.
        editor.open
            && !editor.busy
            && editor
                .controls
                .iter()
                .any(|row| row.action == NodeEditorAction::Save)
    }

    pub(super) fn detail_back(&self, expected_scope: u8) -> bool {
        if expected_scope == 0 || self.detail_back_scope() != expected_scope {
            return false;
        }
        if (4..=6).contains(&expected_scope) {
            return self.dashboard.invoke_request_routing_entity_close();
        }
        if expected_scope < NODE_FORM_BACK_SCOPE {
            self.set_settings_back(false);
        }
        self.dashboard.invoke_application_back()
    }

    pub(super) fn discard_mobile_credential(&self) {
        self.mobile_settings.discard_credential(&self.dashboard);
    }

    pub(super) fn bind_privacy(&self, submit: impl Fn(bool, &str) + 'static) {
        let submit = Rc::new(submit);
        let password = Rc::clone(&submit);
        self.dashboard
            .on_privacy_unlock_password(move |text| password(false, text.as_str()));
        self.dashboard
            .on_privacy_unlock_system(move || submit(true, ""));
    }

    pub(super) fn present_privacy(&self, mode: u8, feedback: &str, system_label: &str) {
        self.dashboard.set_privacy_feedback(feedback.into());
        self.dashboard.set_privacy_password_enabled(mode == 2);
        self.dashboard.set_privacy_system_enabled(mode == 3);
        self.dashboard.set_privacy_system_label(system_label.into());
        self.cover(mode != 1);
    }

    fn cover(&self, covered: bool) {
        self.dashboard.apply_privacy_cover(covered);
        self.adapter.redraw.set(true);
    }

    pub(super) fn set_dark(&self, dark: bool) {
        self.dashboard.set_dark(dark);
    }

    pub(super) fn appearance(&self) -> super::PolarisSlintAppearance {
        use polaris_slint_desktop_surface::AppearanceTheme;

        super::PolarisSlintAppearance {
            theme: match self.dashboard.get_appearance().theme {
                AppearanceTheme::System => 0,
                AppearanceTheme::Light => 1,
                AppearanceTheme::Dark => 2,
            },
            language: u8::try_from(self.dashboard.get_language()).unwrap_or(1),
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        let epoch = self.epoch.borrow().mounted_epoch();
        if let Some(epoch) = epoch {
            self.retire(epoch);
        }
        let _ = self.dashboard.hide();
    }
}
