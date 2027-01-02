//! UIKit owns the product UIWindow and this rendering attachment.
//! Each scene borrows the same process AppRuntime and its executor.
#![allow(
    unsafe_code,
    reason = "UIKit bridge owns its main-thread native view and its C arguments"
)]

mod accessibility;
mod documents;
mod ime;
mod mobile_settings;
mod notifications;
pub(crate) use notifications::{notify_proxy_error, notify_tailscale_login};
mod page_menu;
mod surface;
mod update;
mod viewport;
mod vpn_recovery;
pub(crate) use vpn_recovery::{
    measurement_permission, vpn_read_unavailable, vpn_start_permission_text,
};

use crate::{
    commands::{config, privacy_auth},
    ios_product,
    runtime::AppRuntime,
};
pub(crate) use documents::{
    export_document, pick_document, pick_taildrop_documents, DocumentKind, ImportedDocument,
};
use polaris_application_ui::{mobile_chrome::Rect, window_theme::SavedWindowTheme};
use polaris_slint_desktop_surface::{
    pages::MobileHomeGeometry, ApplicationPage, ApplicationViewport,
};
use std::{
    cell::RefCell,
    ffi::{c_char, CStr, CString},
    num::NonZeroUsize,
    rc::Rc,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use surface::{CopyText, QueueMain, Release, Surface};

thread_local! {
    static SURFACE: RefCell<Option<(u64, Rc<Surface>)>> = const { RefCell::new(None) };
}

static LAST_ATTACHMENT: AtomicU64 = AtomicU64::new(0);
static ACTIVE_ATTACHMENT: AtomicU64 = AtomicU64::new(0);

pub(crate) fn active_attachment() -> u64 {
    ACTIVE_ATTACHMENT.load(Ordering::Acquire)
}

pub(crate) fn render_memory(id: u64) -> String {
    with_surface(id, |surface| surface.render_memory(id))
        .unwrap_or_else(|| "render_memory=unavailable".into())
}

pub(crate) async fn open_browser_url(attachment: u64, address: &str) -> bool {
    extern "C" {
        fn polaris_ios_open_vpn_auth_url(
            attachment: u64,
            address: *const c_char,
            context: usize,
            reply: extern "C" fn(usize, bool),
        );
    }
    type Reply = tokio::sync::oneshot::Sender<bool>;
    extern "C" fn reply(context: usize, opened: bool) {
        // UIKit replies once, including if the original Rust waiter has gone away.
        let sender = unsafe { Box::from_raw(context as *mut Reply) };
        let _ = sender.send(opened);
    }
    if attachment == 0 || attachment != active_attachment() {
        return false;
    }
    let Ok(address) = CString::new(address) else {
        return false;
    };
    let (send, receive) = tokio::sync::oneshot::channel();
    let context = Box::into_raw(Box::new(send)) as usize;
    // Swift copies the borrowed string before dispatching to the main actor.
    unsafe { polaris_ios_open_vpn_auth_url(attachment, address.as_ptr(), context, reply) };
    receive.await.unwrap_or(false)
}
static PRIVACY_EPOCH: AtomicU64 = AtomicU64::new(1);
static PRIVACY_INTERRUPTION_EPOCH: AtomicU64 = AtomicU64::new(1);

fn with_surface<T>(id: u64, operation: impl FnOnce(&Surface) -> T) -> Option<T> {
    let surface = SURFACE.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|(current, _)| *current == id)
            .map(|(_, surface)| Rc::clone(surface))
    })?;
    Some(operation(&surface))
}

/// Called by the product UIKit controller after its scene has launched the
/// existing platform services. The retained UIView is consumed even on failure.
#[no_mangle]
extern "C" fn polaris_ios_surface_create(
    view: usize,
    release: Release,
    queue_main: QueueMain,
    copy_text: CopyText,
) -> u64 {
    let Some(view) = NonZeroUsize::new(view) else {
        return 0;
    };
    if SURFACE.with(|slot| slot.borrow().is_some()) {
        release(view.get());
        return 0;
    }
    let surface = Surface::new(view, release, queue_main, copy_text, |dashboard| {
        let product = ios_product::current().ok_or("iOS app runtime has not been published")?;
        crate::slint_host::bind(
            dashboard,
            product.runtime.clone(),
            product.executor.handle().clone(),
            product.services.clone(),
        )
    });
    match surface {
        Ok(surface) => {
            let id = LAST_ATTACHMENT.fetch_add(1, Ordering::Relaxed) + 1;
            SURFACE.with(|slot| slot.replace(Some((id, Rc::new(surface)))));
            id
        }
        Err(error) => {
            log::error!("Polaris iOS content attachment failed: {error}");
            0
        }
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_destroy(id: u64) {
    let removed = SURFACE.with(|slot| {
        let belongs = slot
            .borrow()
            .as_ref()
            .is_some_and(|(current, _)| *current == id);
        belongs.then(|| slot.replace(None)).flatten()
    });
    if removed.is_some() {
        if ACTIVE_ATTACHMENT
            .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            if let Some(product) = ios_product::current() {
                product.set_foreground(false);
            }
        }
        PRIVACY_INTERRUPTION_EPOCH.fetch_add(1, Ordering::AcqRel);
    }
    drop(removed);
}

#[derive(Clone, Copy, Default, PartialEq)]
#[repr(C)]
struct UIKitRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl UIKitRect {
    fn area(self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Viewport {
    width: f32,
    height: f32,
    scale: f32,
    text_scale: f32,
    body: UIKitRect,
    tabletop_home: UIKitRect,
    book_first: UIKitRect,
    book_second: UIKitRect,
    network_card: UIKitRect,
    top_fade_height: f32,
    scroll_bottom: f32,
    safe_bottom: f32,
    rail_side: i8,
    compact_dock: bool,
    inner_portrait: bool,
    blur: bool,
    folded: bool,
    tabletop: bool,
    left_to_right: bool,
}

impl Viewport {
    fn fades(self) -> [Option<Rect>; 2] {
        let edge = |depth: f32, bottom: bool| {
            let height = depth.min(self.height);
            (height > 0.0).then_some(Rect {
                x: 0.0,
                y: if bottom { self.height - height } else { 0.0 },
                width: self.width,
                height,
            })
        };
        let bottom = if self.scroll_bottom > 0.0 {
            (self.scroll_bottom + 12.0).max(28.0)
        } else {
            0.0
        };
        [edge(self.top_fade_height, false), edge(bottom, true)]
    }

    fn application(self) -> ApplicationViewport {
        let left = self.body.x;
        let right = (self.width - self.body.x - self.body.width).max(0.0);
        ApplicationViewport {
            mobile: true,
            text_scale: self.text_scale,
            inset_start: if self.left_to_right { left } else { right },
            inset_end: if self.left_to_right { right } else { left },
            inset_top: self.body.y,
            inset_bottom: (self.height - self.body.y - self.body.height).max(0.0),
            force_single_column: self.folded,
            tabletop: self.tabletop,
            mobile_column_cap: if self.folded { 1 } else { 2 },
        }
    }

    fn home(self) -> MobileHomeGeometry {
        if self.tabletop_home.width > 0.0 && self.tabletop_home.height > 0.0 {
            MobileHomeGeometry::UnconfirmedFold {
                safe_pane: Some(self.tabletop_home.area()),
            }
        } else if self.book_first.width > 0.0 && self.book_second.width > 0.0 {
            MobileHomeGeometry::Book {
                panes: [self.book_first.area(), self.book_second.area()],
                qualified_outer_tracks: false,
            }
        } else if self.folded {
            MobileHomeGeometry::UnconfirmedFold {
                safe_pane: Some(self.body.area()),
            }
        } else {
            MobileHomeGeometry::Continuous(self.body.area())
        }
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_mount(id: u64, epoch: u64, view: Viewport) -> bool {
    with_surface(id, |surface| match surface.mount(epoch, view) {
        Ok(()) => true,
        Err(error) => {
            log::warn!("Polaris iOS viewport update failed: {error}");
            false
        }
    })
    .unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_retire(id: u64, epoch: u64) {
    with_surface(id, |surface| surface.retire(epoch));
}

#[no_mangle]
extern "C" fn polaris_ios_surface_frame(id: u64, epoch: u64, node_backdrop: bool) -> u8 {
    with_surface(id, |surface| surface.frame(epoch, node_backdrop) as u8).unwrap_or_default()
}

#[no_mangle]
extern "C" fn polaris_ios_surface_touch(
    id: u64,
    epoch: u64,
    phase: u8,
    x: f32,
    y: f32,
    sample_age: f64,
) -> bool {
    with_surface(id, |surface| surface.touch(epoch, phase, x, y, sample_age)).unwrap_or(false)
}

#[repr(C)]
struct ImeSnapshot {
    revision: u64,
    focus: u64,
    text: *const u8,
    length: usize,
    start: usize,
    end: usize,
    caret: UIKitRect,
    kind: u8,
    single_line: bool,
}

impl ImeSnapshot {
    fn disabled(revision: u64) -> Self {
        Self {
            revision,
            focus: 0,
            text: std::ptr::null(),
            length: 0,
            start: 0,
            end: 0,
            caret: UIKitRect::default(),
            kind: 0,
            single_line: false,
        }
    }
}

#[repr(C)]
struct ImeEdit {
    text: *const u8,
    length: usize,
    start: usize,
    end: usize,
    marked_start: usize,
    marked_end: usize,
    marked: bool,
}

#[no_mangle]
extern "C" fn polaris_ios_surface_focus(id: u64, active: bool) {
    with_surface(id, |surface| surface.set_window_active(active));
}

#[no_mangle]
extern "C" fn polaris_ios_surface_set_reduced_motion(id: u64, reduced: bool) {
    with_surface(id, |surface| surface.set_reduced_motion(reduced));
}

#[no_mangle]
extern "C" fn polaris_ios_surface_keyboard(id: u64, rect: UIKitRect) {
    if [rect.x, rect.y, rect.width, rect.height]
        .into_iter()
        .all(f32::is_finite)
    {
        with_surface(id, |surface| surface.set_keyboard(rect));
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_hardware_key(id: u64, epoch: u64, key: u8) -> bool {
    with_surface(id, |surface| surface.hardware_key(epoch, key)).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_accessible_elements(
    id: u64,
    epoch: u64,
    context: usize,
    receive: extern "C" fn(usize, accessibility::Element),
) {
    with_surface(id, |surface| {
        surface.accessible_elements(epoch, |element| receive(context, element));
    });
}

#[no_mangle]
extern "C" fn polaris_ios_surface_accessible_action(
    id: u64,
    epoch: u64,
    node: u64,
    action: u8,
) -> bool {
    with_surface(id, |surface| surface.accessible_action(epoch, node, action)).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_ime_poll(
    id: u64,
    after: u64,
    context: usize,
    receive: extern "C" fn(usize, ImeSnapshot),
) {
    with_surface(id, |surface| {
        surface.input_method_snapshot(after, |snapshot| receive(context, snapshot))
    });
}

#[no_mangle]
unsafe extern "C" fn polaris_ios_ime_edit(id: u64, focus: u64, edit: ImeEdit) -> bool {
    let text = if edit.length == 0 {
        ""
    } else {
        if edit.text.is_null() || edit.length > isize::MAX as usize {
            return false;
        }
        // UIKit lends the contiguous UTF-8 buffer for this call only.
        let Ok(text) =
            std::str::from_utf8(unsafe { std::slice::from_raw_parts(edit.text, edit.length) })
        else {
            return false;
        };
        text
    };
    let marked = edit.marked.then_some(edit.marked_start..edit.marked_end);
    with_surface(id, |surface| {
        surface.ime_edit(focus, text, edit.start..edit.end, marked)
    })
    .unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_ime_return(id: u64, focus: u64) {
    with_surface(id, |surface| surface.ime_return(focus));
}

#[no_mangle]
extern "C" fn polaris_ios_ime_dismiss(id: u64, focus: u64) {
    with_surface(id, |surface| surface.ime_dismiss(focus));
}

fn tab_page(index: u8) -> Option<ApplicationPage> {
    match index {
        0 => Some(ApplicationPage::Home),
        1 => Some(ApplicationPage::Nodes),
        2 => Some(ApplicationPage::Routing),
        3 => Some(ApplicationPage::Connections),
        4 => Some(ApplicationPage::Settings),
        _ => None,
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_destination_allowed(id: u64) -> bool {
    with_surface(id, Surface::destination_allowed).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_navigate(id: u64, index: u8) {
    if let Some(page) = tab_page(index) {
        with_surface(id, |surface| surface.navigate(page));
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_reselect_destination(id: u64, index: u8) {
    if let Some(page) = tab_page(index) {
        with_surface(id, |surface| surface.reselect_destination(page));
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_selected_page(id: u64) -> u8 {
    with_surface(id, Surface::selected_page)
        .map(|page| match page {
            ApplicationPage::Home => 0,
            ApplicationPage::Nodes => 1,
            ApplicationPage::Routing => 2,
            ApplicationPage::Connections => 3,
            ApplicationPage::Settings | ApplicationPage::About | ApplicationPage::Update => 4,
            ApplicationPage::Logs => 5,
        })
        .unwrap_or(u8::MAX)
}

pub(crate) fn publish_vpn_status(
    ui: &polaris_slint_desktop_surface::Dashboard,
    status: &crate::runtime::proxy::ProxyStatus,
) {
    use crate::runtime::proxy::IosSystemVpnPhase;

    vpn_recovery::publish_vpn_recovery(ui, status);
    let error = !status.running
        && !status.starting
        && !status.lifecycle_busy
        && match status.ios_system_vpn {
            Some(phase) => matches!(phase, IosSystemVpnPhase::Unavailable),
            None => status.error_code.is_some(),
        };
    with_surface(active_attachment(), |surface| {
        surface.set_home_tab_error(ui, error);
    });
}

#[no_mangle]
extern "C" fn polaris_ios_surface_home_badge(id: u64) -> u8 {
    with_surface(id, Surface::home_tab_badge).unwrap_or_default()
}

#[no_mangle]
extern "C" fn polaris_ios_surface_set_activity_paging(id: u64, visible: bool) {
    with_surface(id, |surface| surface.set_activity_paging(visible));
}

#[no_mangle]
unsafe extern "C" fn polaris_ios_surface_set_pending_close(id: u64, ticket: *const c_char) -> bool {
    let ticket = if ticket.is_null() {
        ""
    } else {
        unsafe { CStr::from_ptr(ticket) }.to_str().unwrap_or("")
    };
    with_surface(id, |surface| surface.set_pending_close(ticket)).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_page_menu_available(id: u64) -> bool {
    with_surface(id, Surface::has_page_menu).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_set_page_menu(id: u64, anchor: UIKitRect) -> bool {
    with_surface(id, |surface| surface.set_page_menu(anchor)).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_toggle_page_tools(id: u64) -> bool {
    with_surface(id, Surface::toggle_page_tools).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_page_menu_read(
    id: u64,
    context: usize,
    receive: extern "C" fn(usize, *const c_char),
) {
    let owner = ios_product::current().map(|product| product.runtime.as_ref());
    let lang = crate::i18n::runtime_lang(owner);
    let report = with_surface(id, |surface| surface.page_menu(lang))
        .flatten()
        .and_then(|rows| CString::new(rows).ok());
    if let Some(report) = report {
        receive(context, report.as_ptr());
    }
}

#[no_mangle]
unsafe extern "C" fn polaris_ios_page_menu_perform(id: u64, action: *const c_char) -> bool {
    if action.is_null() {
        return false;
    }
    // The UIKit caller lends this JSON only for the duration of the call.
    let Ok(action) = (unsafe { CStr::from_ptr(action) }).to_str() else {
        return false;
    };
    with_surface(id, |surface| surface.perform_page_menu(action)).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_has_settings_back(id: u64) -> bool {
    with_surface(id, Surface::has_settings_back).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_set_settings_back(id: u64, visible: bool) {
    with_surface(id, |surface| surface.set_settings_back(visible));
}

#[no_mangle]
extern "C" fn polaris_ios_surface_set_network_card_actions(id: u64, visible: bool) -> bool {
    with_surface(id, |surface| surface.set_network_card_actions(visible)).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_network_card_open(id: u64) -> bool {
    with_surface(id, Surface::network_card_open).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_home_picker_title(
    id: u64,
    context: usize,
    receive: extern "C" fn(usize, *const c_char),
) {
    if let Some(title) =
        with_surface(id, Surface::picker_title).and_then(|title| CString::new(title.as_str()).ok())
    {
        receive(context, title.as_ptr());
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_node_sheet_height(id: u64) -> f32 {
    with_surface(id, Surface::node_sheet_height).unwrap_or(0.0)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_node_sheet_header(
    id: u64,
    context: usize,
    receive: extern "C" fn(usize, *const c_char, *const c_char, *const c_char, bool, bool),
) {
    let Some(header) = with_surface(id, Surface::node_sheet_header).flatten() else {
        return;
    };
    let Ok(title) = CString::new(header.title.as_str()) else {
        return;
    };
    let (cancel, save, can_save) = match header.actions {
        Some((cancel, save, can_save)) => {
            let (Ok(cancel), Ok(save)) =
                (CString::new(cancel.as_str()), CString::new(save.as_str()))
            else {
                return;
            };
            (Some(cancel), Some(save), can_save)
        }
        None => (None, None, false),
    };
    receive(
        context,
        title.as_ptr(),
        cancel
            .as_ref()
            .map_or(std::ptr::null(), |label| label.as_ptr()),
        save.as_ref()
            .map_or(std::ptr::null(), |label| label.as_ptr()),
        header.can_close,
        can_save,
    );
}

#[no_mangle]
extern "C" fn polaris_ios_surface_set_node_sheet(
    id: u64,
    hosted: bool,
    native_header: bool,
    native_form_header: bool,
) {
    with_surface(id, |surface| {
        surface.set_node_sheet(hosted, native_header, native_form_header)
    });
}

#[no_mangle]
extern "C" fn polaris_ios_surface_save_node_sheet(id: u64) -> bool {
    with_surface(id, Surface::save_node_sheet).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_cancel_node_sheet(id: u64) -> bool {
    with_surface(id, Surface::cancel_node_sheet).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_settings_back(id: u64) -> bool {
    with_surface(id, Surface::settings_back).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_detail_back_scope(id: u64) -> u8 {
    with_surface(id, Surface::detail_back_scope).unwrap_or(0)
}

#[no_mangle]
extern "C" fn polaris_ios_surface_detail_back(id: u64, scope: u8) -> bool {
    with_surface(id, |surface| surface.detail_back(scope)).unwrap_or(false)
}

#[no_mangle]
extern "C" fn polaris_ios_language() -> u8 {
    let runtime = ios_product::current().map(|product| product.runtime.as_ref());
    match crate::i18n::runtime_lang(runtime) {
        crate::i18n::Lang::ZhCN => 0,
        crate::i18n::Lang::EnUS => 1,
        crate::i18n::Lang::ZhTW => 2,
        crate::i18n::Lang::Ru => 3,
        crate::i18n::Lang::Fa => 4,
    }
}

#[no_mangle]
extern "C" fn polaris_ios_surface_set_dark(id: u64, dark: bool) {
    with_surface(id, |surface| surface.set_dark(dark));
}

#[no_mangle]
extern "C" fn polaris_ios_saved_theme() -> u8 {
    let Some(owner) = ios_product::current().map(|product| product.runtime.as_ref()) else {
        return 0;
    };
    match crate::ui_read::UiReadDispatch::from_owner(owner).ios_startup_window_theme() {
        SavedWindowTheme::System => 0,
        SavedWindowTheme::Light => 1,
        SavedWindowTheme::Dark => 2,
    }
}

#[derive(Default)]
#[repr(C)]
struct PolarisSlintAppearance {
    theme: u8,
    language: u8,
}

#[no_mangle]
extern "C" fn polaris_ios_surface_appearance(id: u64) -> PolarisSlintAppearance {
    with_surface(id, Surface::appearance).unwrap_or_default()
}

// UIKit deliberately drives these callbacks. The old AppRuntime and job
// owners survive scene disconnection and are reused when the scene returns.
#[no_mangle]
extern "C" fn polaris_ios_scene_activity(id: u64, phase: u8) {
    if with_surface(id, |_| ()).is_none() {
        return;
    }
    let Some(product) = ios_product::current() else {
        return;
    };
    let owner = &product.runtime;
    let measurement = owner.measurement_scheduler.get();
    match phase {
        0 => {
            ACTIVE_ATTACHMENT.store(0, Ordering::Release);
            product.set_foreground(false);
            PRIVACY_EPOCH.fetch_add(1, Ordering::AcqRel);
            owner.stats.set_ios_stats_foreground(false);
            let config = Arc::clone(&owner.config);
            let proxy = Arc::clone(&owner.proxy);
            let scheduler = measurement.cloned();
            product.executor.spawn_blocking(move || {
                crate::runtime::measurement_ledger::relaunch::save_from_owners(
                    &config,
                    &proxy,
                    scheduler.as_deref(),
                );
            });
            if let Some(scheduler) = measurement {
                scheduler.on_suspended();
            }
        }
        1 => {
            owner.proxy.spawn_ios_api_recovery();
            product.resume_due_resources();
            if let Some(scheduler) = measurement {
                scheduler.on_resumed();
            }
        }
        2 => {
            ACTIVE_ATTACHMENT.store(id, Ordering::Release);
            owner.stats.set_ios_stats_foreground(true);
            product.set_foreground(true);
            crate::logging::memory::record_ios_scene(id, "active");
        }
        3 => crate::logging::memory::record_ios_scene(id, "background"),
        _ => {}
    }
}

#[no_mangle]
extern "C" fn polaris_ios_privacy_bind(
    id: u64,
    context: usize,
    submit: extern "C" fn(usize, bool, *const u8, usize),
) {
    with_surface(id, |surface| {
        surface.bind_privacy(move |system, input| {
            submit(context, system, input.as_ptr(), input.len());
        });
    });
}

#[no_mangle]
extern "C" fn polaris_ios_privacy_present(id: u64, mode: u8, biometry: u8, feedback: u8) {
    let owner = ios_product::current().map(|product| product.runtime.as_ref());
    let lang = crate::i18n::runtime_lang(owner);
    let feedback = match feedback {
        3 => crate::slint_host::words(lang, "privacy", "unlockFailed"),
        4 => crate::slint_host::words(lang, "privacy", "wrongPassword"),
        _ => "",
    };
    let key = match (mode, biometry) {
        (3, 1) => "unlockWithTouchId",
        (3, 2) => "unlockWithFaceId",
        _ => "",
    };
    let label = if key.is_empty() {
        ""
    } else {
        crate::slint_host::words(lang, "privacy", key)
    };
    with_surface(id, |surface| surface.present_privacy(mode, feedback, label));
}

#[no_mangle]
extern "C" fn polaris_ios_privacy_invalidate(id: u64) {
    with_surface(id, |surface| {
        PRIVACY_EPOCH.fetch_add(1, Ordering::AcqRel);
        PRIVACY_INTERRUPTION_EPOCH.fetch_add(1, Ordering::AcqRel);
        surface.discard_mobile_credential();
    });
}

#[no_mangle]
extern "C" fn polaris_ios_privacy_locked() -> bool {
    config::PRIVACY_MODE.load(Ordering::Acquire)
}

#[no_mangle]
extern "C" fn polaris_ios_privacy_protected() -> bool {
    polaris_ios_privacy_locked()
        || ios_product::current()
            .and_then(|product| {
                product
                    .runtime
                    .config()
                    .with_shell_preferences(|saved| saved.auto_privacy_mode)
                    .ok()
            })
            .unwrap_or(true)
}

/// The privacy reply uses the existing authority and never sends credentials to Slint.
#[no_mangle]
extern "C" fn polaris_ios_privacy_read(
    id: u64,
    context: usize,
    receive: extern "C" fn(usize, u8, u8, u64),
) {
    if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id {
        receive(context, 0, 0, 0);
        return;
    }
    let Some(product) = ios_product::current() else {
        receive(context, 0, 0, 0);
        return;
    };
    let epoch = PRIVACY_EPOCH.load(Ordering::Acquire);
    product.executor.spawn(async move {
        let owner = &product.runtime;
        let mut deadline = 0;
        let mut read = || {
            let (reply, observed_deadline) = config::read_runtime_privacy_mode(owner.config());
            deadline = observed_deadline;
            reply.success.then_some(reply.data).flatten()
        };
        let mut biometry = 0;
        let mut mode = match read() {
            Some(false) => 1,
            Some(true) => {
                let (availability, detected) = privacy_auth::native_ios_capability().await;
                if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id
                    || PRIVACY_EPOCH.load(Ordering::Acquire) != epoch
                {
                    receive(context, 0, 0, 0);
                    return;
                }
                let method = config::resolve_runtime_privacy_method(
                    owner.config(),
                    availability,
                    |_| refresh_quick_controls_after_privacy_change(product),
                    || {},
                );
                match method {
                    Ok(config::Method::Password) => 2,
                    Ok(config::Method::System) => {
                        biometry = detected;
                        3
                    }
                    // The existing no-credential transition may have
                    // released the lock. Only a fresh read may open it.
                    Ok(config::Method::None) if read() == Some(false) => 1,
                    _ => 0,
                }
            }
            None => 0,
        };
        let enabled = owner
            .config()
            .with_shell_preferences(|saved| saved.auto_privacy_mode)
            .unwrap_or_else(|_| {
                mode = 0;
                true
            });
        if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id
            || PRIVACY_EPOCH.load(Ordering::Acquire) != epoch
        {
            receive(context, 0, 0, 0);
        } else {
            let idle_deadline = if enabled && mode == 1 { deadline } else { 0 };
            receive(context, mode, biometry, idle_deadline);
        }
    });
}

fn refresh_quick_controls_after_privacy_change(product: &ios_product::Product) {
    // The preference is already committed. Refresh the App Group projection
    // without applying other saved routing changes during authentication.
    let proxy = Arc::clone(&product.runtime.proxy);
    product
        .executor
        .spawn(async move { proxy.push_pending_changes() });
}

#[no_mangle]
extern "C" fn polaris_ios_privacy_touch(id: u64) {
    if ACTIVE_ATTACHMENT.load(Ordering::Acquire) == id {
        config::privacy_touch(crate::runtime::subscription_scheduler::now_ms());
    }
}

/// Only the current frontmost content controller may admit an unlock. A
/// system prompt may temporarily deactivate the window after admission.
#[no_mangle]
unsafe extern "C" fn polaris_ios_privacy_unlock(
    id: u64,
    input: *const u8,
    length: usize,
    system: bool,
    context: usize,
    receive: extern "C" fn(usize, u8),
) {
    if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id
        || input.is_null()
        || length == 0
        || length > isize::MAX as usize
    {
        receive(context, 0);
        return;
    }
    // Swift borrows UTF-8 from the current curtain submission for the call.
    let Ok(input) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(input, length) })
    else {
        receive(context, 0);
        return;
    };
    let Some(product) = ios_product::current() else {
        receive(context, 0);
        return;
    };
    let input = input.to_owned();
    let epoch = PRIVACY_EPOCH.load(Ordering::Acquire);
    let interruption = PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire);
    product.executor.spawn(async move {
        if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id
            || PRIVACY_EPOCH.load(Ordering::Acquire) != epoch
            || !config::PRIVACY_MODE.load(Ordering::Acquire)
        {
            receive(context, 0);
            return;
        }
        let availability = privacy_auth::native_ios_availability().await;
        let interrupted = || PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire) != interruption;
        if interrupted() || ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id {
            receive(context, 0);
            return;
        }
        let result = if system {
            let verify = async {
                let result = privacy_auth::native_ios_authenticate(&input).await;
                if interrupted() {
                    Err(privacy_auth::AuthError::Canceled)
                } else {
                    privacy_auth::remember(result)
                }
            };
            match config::system_unlock_core(availability, verify, || {}).await {
                Ok(()) => 1,
                Err((_, "PRIVACY_AUTH_CANCELED")) => 2,
                Err(_) => 3,
            }
        } else {
            let response = config::unlock_runtime_with_password(
                product.runtime.config(),
                availability,
                &input,
                || {},
            )
            .await;
            match (
                response.success,
                response.data.and_then(|data| data["ok"].as_bool()),
            ) {
                (true, Some(true)) => 1,
                (true, Some(false)) => 4,
                _ => 3,
            }
        };
        receive(context, result);
    });
}

/// A widget can request a start, never a stop. Wait for authoritative status
/// and the regular saved-configuration and admission checks used by Home.
#[no_mangle]
extern "C" fn polaris_ios_quick_connect(
    id: u64,
    context: usize,
    receive: extern "C" fn(usize, bool),
) {
    let Some(product) = ios_product::current() else {
        receive(context, false);
        return;
    };
    product.executor.spawn(async move {
        let handled = quick_connect(id, &product.runtime).await;
        receive(context, handled);
    });
}

async fn quick_connect(id: u64, owner: &AppRuntime) -> bool {
    use crate::{
        commands::proxy::{start_runtime_proxy, RuntimeProxyStartIntent},
        i18n,
        ui_read::UiReadDispatch,
    };
    use std::sync::atomic::Ordering::Relaxed;
    if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id || config::PRIVACY_MODE.load(Relaxed) {
        return false;
    }
    let reply = UiReadDispatch::from_owner(owner)
        .ios_runtime_snapshot(|generation| {
            owner.proxy.activate_observed_ios_reads(generation);
        })
        .await;
    let Some(status) = reply.data else {
        return false;
    };
    if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id || config::PRIVACY_MODE.load(Relaxed) {
        return false;
    }
    if status.running || status.starting || status.lifecycle_busy || status.ios_system_vpn.is_some()
    {
        return true;
    }
    // Keep the existing background lease once the frontmost widget request
    // has been admitted. The Runtime handles the normal VPN authorization.
    let _background = polaris_ios_services::background_time().await;
    if ACTIVE_ATTACHMENT.load(Ordering::Acquire) != id || config::PRIVACY_MODE.load(Relaxed) {
        return false;
    }
    let interruption = PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire);
    let response = Box::pin(start_runtime_proxy(
        owner,
        RuntimeProxyStartIntent::EXPLICIT,
        || {
            i18n::t(
                i18n::runtime_lang(Some(owner)),
                i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES,
            )
        },
    ))
    .await;
    if !response.success {
        let code = response.code;
        let generation = owner.proxy().core_generation();
        log::info!("Polaris QuickControls app connect failed: {code:?}");
        let _ = slint::invoke_from_event_loop(move || {
            if ACTIVE_ATTACHMENT.load(Ordering::Acquire) == id
                && PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire) == interruption
                && !polaris_ios_privacy_locked()
                && ios_product::current()
                    .is_some_and(|product| product.runtime.proxy().core_generation() == generation)
            {
                with_surface(id, |surface| {
                    surface.show_quick_connect_failure(vpn_recovery::connect_failure_text(
                        code.as_deref(),
                    ));
                });
            }
        });
    }
    true
}
