//! The status icon stays a platform object. Its floating presentation is a
//! Slint window; user actions still go to the application's existing owners.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use polaris_config_engine::user_config::auto_select::AutoSelectTarget;
use polaris_config_engine::user_config::dns_constants::{BLOCK_SERVER_ID, DIRECT_SERVER_ID};
use polaris_slint_desktop_surface::pages::PageIntent;
use polaris_slint_desktop_update_window::{TrayFrame, TrayLatency, TrayPresentation, TrayRow};
use polaris_system_integration::tray_overlay::placement::{
    overlay_xy, resolve_tray_edge, PhysicalRect, ScreenArea, TrayEdge,
};
use slint::winit_030::winit::{event::WindowEvent, window::WindowAttributes};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};

use crate::app_tray::{
    parse_menu_action, read_native_tray_menu_model, tray_node_measurement, MenuAction,
    TrayMenuGroupLabel, MENU_ID_ROUTING, MENU_ID_SELECT, MENU_ID_TAKEOVER,
};
use crate::i18n::{self, key, Lang};
use crate::runtime::{
    measurement_ledger::display::native::{self, Measurement, MeasurementSnapshot},
    proxy::native_auto::NativeAutoStatus,
    AppRuntime,
};
use crate::slint_host::actions::ManualMeasurementReceipt;
use crate::slint_host::node_presentation::{fallback_flag, node_flag};
use crate::slint_host::system_proxy_live::{Demand, Scope, SystemProxyLive};
use crate::tray::{self, TrayState};
use crate::ui_read::desktop_core::{DesktopCoreRead, TrayProxyAction};

use super::{dashboard::words, DesktopAppearance};
mod measurement;
pub(crate) use measurement::{TrayMeasurementRead, TrayMeasurements};

#[cfg(target_os = "linux")]
mod linux_notification;
#[cfg(target_os = "linux")]
pub(crate) use linux_notification::{send_linux_notification, send_linux_notification_async};

thread_local! {
    static CREATING: Cell<bool> = const { Cell::new(false) };
    static PRESENTATION_ID: Cell<u64> = const { Cell::new(0) };
    static OPEN: RefCell<Option<OpenTray>> = const { RefCell::new(None) };
    #[cfg(any(target_os = "macos", windows))]
    static PARKED: RefCell<Option<ParkedTray>> = const { RefCell::new(None) };
    static LAST_DISMISS: Cell<Option<Instant>> = const { Cell::new(None) };
}

struct OpenTray {
    window: TrayPresentation,
    live: Arc<AtomicBool>,
    _refresh: Timer,
    nodes: Rc<RefCell<TrayNodesView>>,
    notice: Rc<RefCell<TrayNotice>>,
    selection: TraySelectionFeedback,
    #[cfg(target_os = "macos")]
    _outside_click: Option<OutsideClick>,
}

impl OpenTray {
    fn show_notice(&self, notice: TrayNotice, lang: Lang) {
        let mut frame = self.window.get_frame();
        frame.notice = notice.display(lang).into();
        *self.notice.borrow_mut() = notice;
        self.window.set_frame(frame);
    }
}

#[derive(Default)]
struct TraySelectionFeedback {
    presentation_id: u64,
    rejected_intent: Cell<Option<u64>>,
}

impl TraySelectionFeedback {
    fn reject(&self, presentation_id: u64, intent: u64, current: bool) -> bool {
        if self.presentation_id != presentation_id || !self.accepts_pending(intent, current) {
            return false;
        }
        self.rejected_intent.set(Some(intent));
        true
    }

    fn accepts_pending(&self, intent: u64, current: bool) -> bool {
        current && self.rejected_intent.get() != Some(intent)
    }
}

pub(crate) fn present_selection_rejection(
    owner: Weak<AppRuntime>,
    presentation_id: u64,
    intent: u64,
) -> Result<(), slint::EventLoopError> {
    slint::invoke_from_event_loop(move || {
        let Some(owner) = owner.upgrade() else { return };
        OPEN.with_borrow(|open| {
            let Some(open) = open else { return };
            if open.live.load(Ordering::Acquire)
                && open.selection.reject(
                    presentation_id,
                    intent,
                    owner.proxy().selector_intent_is_current(intent),
                )
            {
                open.show_notice(
                    TrayNotice::Message("tray.actionFailedDetail"),
                    i18n::runtime_lang(Some(&owner)),
                );
            }
        });
    })
}

#[derive(Default)]
enum TrayNotice {
    #[default]
    Empty,
    Text(String),
    Message(&'static str),
    Selection {
        key: &'static str,
        label: &'static str,
        name: Option<String>,
    },
    Failure(&'static str),
}

impl TrayNotice {
    fn display(&self, lang: Lang) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Text(text) => text.clone(),
            Self::Message(key) => i18n::t(lang, key),
            Self::Selection { key, label, name } => {
                let fallback = i18n::t(lang, label);
                i18n::t(lang, key).replace("{{node}}", name.as_deref().unwrap_or(&fallback))
            }
            Self::Failure(label) => action_failure(lang, label),
        }
    }
}

struct TrayNodesRead {
    saved_revision: u64,
    network_epoch: Option<u64>,
    auto: NativeAutoStatus,
    measurements: Option<MeasurementSnapshot>,
    protocols: std::collections::HashMap<String, String>,
}

impl TrayNodesRead {
    fn read(runtime: &AppRuntime) -> crate::response::ApiResponse<Self> {
        let saved_revision = runtime.config().saved_revision();
        let network_epoch = runtime.proxy().network_epoch();
        let auto = runtime.proxy().native_auto_cached_status();
        let measurements = native::snapshot(runtime).data;
        let protocols = runtime
            .config()
            .with_current(|cfg| {
                cfg["servers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        let protocol = row["protocol"].as_str()?;
                        let label = match protocol {
                            "wireguard" => "WG".into(),
                            "tailscale" => "TS".into(),
                            "shadowsocks" => "SS".into(),
                            "hysteria2" => "Hy2".into(),
                            "masque-client" => "MASQUE".into(),
                            "ikev2-client" => "IKEv2".into(),
                            other => other.to_ascii_uppercase(),
                        };
                        Some((row["id"].as_str()?.to_owned(), label))
                    })
                    .collect()
            })
            .unwrap_or_default();
        crate::response::ApiResponse::ok(Self {
            saved_revision,
            network_epoch,
            auto,
            measurements,
            protocols,
        })
    }
}

#[derive(Default)]
pub(super) struct TrayNodesView {
    report: Option<TrayNodesRead>,
    showing_nodes: bool,
    expanded: RefCell<BTreeMap<AutoSelectTarget, bool>>,
    next_read: Option<Instant>,
    read: Option<tokio::task::JoinHandle<Option<TrayNodesRead>>>,
}

impl TrayNodesView {
    fn stop_reading(&mut self) {
        if let Some(read) = self.read.take() {
            read.abort();
        }
        self.next_read = None;
        self.report = None;
    }

    fn poll(
        &mut self,
        runtime: &Arc<AppRuntime>,
        executor: &tokio::runtime::Handle,
        node_pane: bool,
        has_recent: bool,
        measuring: bool,
    ) {
        self.set_node_pane(node_pane);
        if !node_pane && !has_recent {
            self.stop_reading();
            return;
        }
        if self.read.as_ref().is_some_and(|read| read.is_finished()) {
            use futures::FutureExt;
            self.report = self
                .read
                .take()
                .and_then(|read| read.now_or_never()?.ok().flatten());
        }
        let now = Instant::now();
        let binding_changed = self.current_report(runtime).is_none();
        let immediate = measuring || binding_changed;
        if self.read.is_none() && (immediate || self.next_read.is_none_or(|next| now >= next)) {
            let owner = runtime.clone();
            self.read = Some(executor.spawn(async move {
                crate::commands::speedtest::read_speed_test_snapshot(move || {
                    TrayNodesRead::read(&owner)
                })
                .await
                .data
            }));
            self.next_read = Some(now + Duration::from_secs(5));
        }
    }

    fn current_report(&self, runtime: &AppRuntime) -> Option<&TrayNodesRead> {
        self.report.as_ref().filter(|read| {
            read.saved_revision == runtime.config().saved_revision()
                && read.network_epoch == runtime.proxy().network_epoch()
                && read.auto.generation == runtime.proxy().core_generation()
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) fn indicator_menu(
        &mut self,
        host: &TrayHost,
        lang: Lang,
    ) -> Option<crate::app_tray::TrayMenuModel> {
        use crate::runtime::view_preferences::NodeSort;
        let runtime = host.runtime.upgrade()?;
        let render = |report: Option<&TrayNodesRead>| {
            let table = report.and_then(|r| r.measurements.as_ref());
            let now = crate::runtime::subscription_scheduler::now_ms();
            read_native_tray_menu_model(&runtime, || lang, table, now).0
        };
        if runtime.view_preferences.node_sort() != NodeSort::Latency {
            self.stop_reading();
            return Some(render(None));
        }
        // The shared card already reads the ledger while it is visible.
        if let Some(menu) = OPEN.with_borrow(|open| {
            let nodes = open.as_ref()?.nodes.borrow();
            Some(render(Some(nodes.current_report(&runtime)?)))
        }) {
            self.stop_reading();
            return Some(menu);
        }
        self.poll(&runtime, &host.executor, false, true, false);
        Some(render(self.current_report(&runtime)))
    }

    fn set_node_pane(&mut self, visible: bool) {
        self.showing_nodes = visible;
        if !visible {
            self.expanded.get_mut().clear();
        }
    }

    fn group_is_open(&self, target: &AutoSelectTarget, default_open: bool) -> bool {
        *self
            .expanded
            .borrow_mut()
            .entry(target.clone())
            .or_insert(default_open)
    }

    fn toggle_group(&mut self, rendered: &ModelRc<TrayRow>, target: AutoSelectTarget) {
        let rendered_open = rendered.iter().any(|row| {
            row.checked
                && row
                    .action
                    .strip_prefix("@group:")
                    .and_then(|id| serde_json::from_str::<AutoSelectTarget>(id).ok())
                    .as_ref()
                    == Some(&target)
        });
        self.expanded.get_mut().insert(target, !rendered_open);
    }
}

impl Drop for TrayNodesView {
    fn drop(&mut self) {
        self.stop_reading();
    }
}

#[cfg(any(target_os = "macos", windows))]
struct ParkedTray {
    window: TrayPresentation,
    hidden_at: Instant,
}

#[derive(Clone, Default)]
struct TrayFeedback {
    window: slint::Weak<TrayPresentation>,
    live: Option<Arc<AtomicBool>>,
    presentation_id: u64,
}

impl TrayFeedback {
    fn upgrade(&self) -> Option<TrayPresentation> {
        if self.live.as_ref()?.load(Ordering::Acquire) {
            return self.window.upgrade();
        }
        None
    }

    fn upgrade_in_event_loop(
        &self,
        action: impl FnOnce(TrayPresentation) + Send + 'static,
    ) -> Result<(), slint::EventLoopError> {
        let Some(live) = self.live.clone() else {
            return Ok(());
        };
        self.window.upgrade_in_event_loop(move |window| {
            if live.load(Ordering::Acquire) {
                action(window);
            }
        })
    }
}

#[cfg(target_os = "macos")]
struct OutsideClick(objc2::rc::Retained<objc2::runtime::AnyObject>);

#[cfg(target_os = "macos")]
impl OutsideClick {
    fn install(window: TrayFeedback) -> Option<Self> {
        use block2::RcBlock;
        use objc2_app_kit::{NSEvent, NSEventMask};
        use std::ptr::NonNull;

        // A menu bar click can leave this window key, so it also needs the
        // passive AppKit monitor used by the existing desktop tray.
        let handler: RcBlock<dyn Fn(NonNull<NSEvent>)> = RcBlock::new(move |_| {
            let _ = window.upgrade_in_event_loop(|_| dismiss());
        });
        let mask =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &handler).map(Self)
    }
}

#[cfg(target_os = "macos")]
impl Drop for OutsideClick {
    fn drop(&mut self) {
        // SAFETY: this retained token came from AppKit's global event monitor
        // registration. The tray window and its token are local to the UI loop.
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&self.0) };
    }
}

pub(crate) fn window_attributes(attrs: WindowAttributes) -> WindowAttributes {
    if !CREATING.get() {
        return attrs;
    }
    let attrs = attrs.with_resizable(false);
    #[cfg(target_os = "macos")]
    let attrs = {
        use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
        attrs.with_accepts_first_mouse(true)
    };
    #[cfg(windows)]
    let attrs = {
        use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
        attrs.with_skip_taskbar(true)
    };
    attrs
}

#[derive(Clone, Copy)]
pub(crate) struct TrayAnchor {
    pub(crate) icon: PhysicalRect,
    pub(crate) screen: ScreenArea,
    pub(crate) work: ScreenArea,
    pub(crate) scale: f64,
}

pub(crate) struct TrayHost {
    pub(crate) system_proxy_live: Arc<SystemProxyLive>,
    pub(crate) runtime: Weak<AppRuntime>,
    pub(crate) executor: tokio::runtime::Handle,
    pub(crate) popup: Arc<super::update_popup::PopupHost>,
    pub(super) appearance: Arc<dyn Fn() -> DesktopAppearance + Send + Sync>,
    pub(crate) dispatch: Box<dyn Fn(MenuAction) + Send + Sync>,
    pub(crate) review: Box<dyn Fn() + Send + Sync>,
    pub(crate) measurements: TrayMeasurements,
    pub(super) routing_intent: AtomicU64,
}

impl TrayHost {
    pub(crate) fn toggle(self: &Arc<Self>, anchor: Option<TrayAnchor>) -> Result<(), String> {
        if OPEN.with_borrow(|open| open.is_some()) {
            dismiss();
            return Ok(());
        }
        if LAST_DISMISS
            .get()
            .is_some_and(|at| at.elapsed() < Duration::from_millis(150))
        {
            return Ok(());
        }
        let runtime = self.runtime.upgrade().ok_or("application has stopped")?;
        let appearance = (self.appearance)();
        let lang = appearance.lang;
        CREATING.set(true);
        let initialized = (|| {
            let window = open_presentation()?;
            let presentation_id = PRESENTATION_ID.with(|counter| {
                let next = counter
                    .get()
                    .checked_add(1)
                    .ok_or("tray presentation ID overflow")?;
                counter.set(next);
                Ok::<_, &str>(next)
            })?;
            let live = Arc::new(AtomicBool::new(true));
            let feedback = TrayFeedback {
                window: window.as_weak(),
                live: Some(live.clone()),
                presentation_id,
            };
            window.invoke_reset_menu();
            window.set_proxy_action(0);
            window.set_auto_busy(false);
            window.set_frame(frame(
                &runtime,
                &self.system_proxy_live,
                lang,
                false,
                "",
                0,
                None,
            ));
            window.set_rtl(lang == Lang::Fa);
            window.set_dark(appearance.dark);
            window.set_follow_system_theme(appearance.follows_system_theme());
            if let Some(anchor) =
                anchor.filter(|anchor| anchor.scale.is_finite() && anchor.scale > 0.0)
            {
                let preferred = if cfg!(target_os = "macos") {
                    TrayEdge::Top
                } else {
                    TrayEdge::Bottom
                };
                let edge =
                    resolve_tray_edge(Some(anchor.icon), anchor.screen, anchor.work, preferred);
                let preferred_size = (
                    (f64::from(window.get_menu_width()) * anchor.scale).round() as u32,
                    (f64::from(window.get_menu_height()) * anchor.scale).round() as u32,
                );
                let gap = ((if cfg!(windows) { 12.0 } else { 1.0 }) * anchor.scale).round() as i32;
                let size = anchor.work.fit_menu(preferred_size, gap.max(1));
                let (x, y) = overlay_xy(Some(anchor.icon), anchor.work, size, gap.max(1), edge);
                #[cfg(target_os = "macos")]
                {
                    use slint::{LogicalPosition, LogicalSize};
                    window
                        .window()
                        .set_size(LogicalSize::new(size.0 as f32, size.1 as f32));
                    window
                        .window()
                        .set_position(LogicalPosition::new(x as f32, y as f32));
                }
                #[cfg(not(target_os = "macos"))]
                {
                    use slint::{PhysicalPosition, PhysicalSize};
                    window.window().set_size(PhysicalSize::new(size.0, size.1));
                    window.window().set_position(PhysicalPosition::new(x, y));
                }
            }
            window.on_keyboard_move({
                let weak = feedback.clone();
                move |current, movement| {
                    let Some(window) = weak.upgrade() else { return };
                    let frame = window.get_frame();
                    let rows = if window.get_show_nodes() {
                        &frame.nodes
                    } else {
                        &frame.menu
                    };
                    let enabled = rows.iter().enumerate().filter_map(|(index, row)| {
                        (row.enabled && !row.heading && !(row.auto && window.get_auto_busy()))
                            .then(|| i32::try_from(index).ok())
                            .flatten()
                    });
                    if let Some(index) = tray_keyboard_target(enabled, current, movement) {
                        window.invoke_focus_menu_row(index);
                    }
                }
            });
            window.on_dismiss(dismiss);
            let focused = Cell::new(false);
            let focused_window = feedback.clone();
            window.window().on_winit_window_event(move |_, event| {
                match event {
                    WindowEvent::Focused(true) => focused.set(true),
                    WindowEvent::Focused(false) if focused.get() => {
                        let _ = focused_window.upgrade_in_event_loop(|_| dismiss());
                    }
                    _ => {}
                }
                EventResult::Propagate
            });
            let closing_window = feedback.clone();
            window.window().on_close_requested(move || {
                let _ = closing_window.upgrade_in_event_loop(|_| dismiss());
                slint::CloseRequestResponse::KeepWindowShown
            });
            let checking = Rc::new(Cell::new(false));
            let notice = Rc::new(RefCell::new(TrayNotice::default()));
            let nodes = Rc::new(RefCell::new(TrayNodesView::default()));
            let owner = self.clone();
            let weak = feedback.clone();
            window.on_action({
                let nodes = nodes.clone();
                let checking = checking.clone();
                let notice = notice.clone();
                move |id| {
                    if let Some(group) = id.strip_prefix("@group:") {
                        if let (Ok(group), Some(window)) =
                            (serde_json::from_str(group), weak.upgrade())
                        {
                            nodes
                                .borrow_mut()
                                .toggle_group(&window.get_frame().nodes, group);
                            if let Some(runtime) = owner.runtime.upgrade() {
                                let lang = (owner.appearance)().lang;
                                apply_frame(
                                    &window,
                                    frame(
                                        &runtime,
                                        &owner.system_proxy_live,
                                        lang,
                                        checking.get(),
                                        &notice.borrow().display(lang),
                                        window.get_proxy_action(),
                                        Some(&nodes.borrow()),
                                    ),
                                );
                            }
                        }
                        return;
                    }
                    if id == "@auto-refresh" {
                        owner.auto_action(None, weak.clone());
                        return;
                    }
                    if let Some(target) = id.strip_prefix("@auto:") {
                        if let Ok(target) = serde_json::from_str(target) {
                            owner.auto_action(Some(target), weak.clone());
                        }
                        return;
                    }
                    match parse_menu_action(id.as_str()) {
                        Some(MenuAction::CheckUpdate) if !checking.replace(true) => {
                            *notice.borrow_mut() = TrayNotice::Empty;
                            if let (Some(runtime), Some(window)) =
                                (owner.runtime.upgrade(), weak.upgrade())
                            {
                                let lang = (owner.appearance)().lang;
                                window.refresh_frame(frame(
                                    &runtime,
                                    &owner.system_proxy_live,
                                    lang,
                                    true,
                                    "",
                                    window.get_proxy_action(),
                                    Some(&nodes.borrow()),
                                ));
                            }
                            owner.check_update(false, weak.clone());
                        }
                        Some(MenuAction::CheckUpdate) | None => {}
                        Some(MenuAction::ToggleProxy) => owner.toggle_proxy(false, weak.clone()),
                        Some(MenuAction::SelectExit(node)) => {
                            owner.select_exit(node, false, weak.clone())
                        }
                        Some(MenuAction::SpeedTest) => owner.speed_test(false, weak.clone()),
                        Some(MenuAction::Routing(mode)) => owner.routing(mode, false, weak.clone()),
                        Some(MenuAction::Takeover(mode)) => {
                            owner.takeover(mode, false, weak.clone())
                        }
                        Some(MenuAction::Lock) => {
                            let (Some(runtime), Some(window)) =
                                (owner.runtime.upgrade(), weak.upgrade())
                            else {
                                return;
                            };
                            let lang = (owner.appearance)().lang;
                            match lock_now(&runtime, lang) {
                                Ok(()) => dismiss(),
                                Err(message) => window.invoke_operation_notice(message.into()),
                            }
                        }
                        Some(action) => {
                            dismiss();
                            (owner.dispatch)(action);
                        }
                    }
                }
            });
            window.on_update_result({
                let nodes = nodes.clone();
                let checking = checking.clone();
                let notice = notice.clone();
                let owner = self.clone();
                let weak = feedback.clone();
                move |result| {
                    checking.set(false);
                    if result == 1 {
                        dismiss();
                        return;
                    }
                    let key = if result == 0 {
                        key::TRAY_NO_UPDATE_AVAILABLE
                    } else {
                        key::TRAY_UPDATE_CHECK_FAILED
                    };
                    if let (Some(runtime), Some(window)) = (owner.runtime.upgrade(), weak.upgrade())
                    {
                        let lang = (owner.appearance)().lang;
                        *notice.borrow_mut() = TrayNotice::Message(key);
                        window.refresh_frame(frame(
                            &runtime,
                            &owner.system_proxy_live,
                            lang,
                            false,
                            &notice.borrow().display(lang),
                            window.get_proxy_action(),
                            Some(&nodes.borrow()),
                        ));
                    }
                }
            });
            window.on_operation_notice({
                let nodes = nodes.clone();
                let weak = feedback.clone();
                let owner = self.clone();
                let notice = notice.clone();
                let checking = checking.clone();
                move |message| {
                    *notice.borrow_mut() = TrayNotice::Text(message.to_string());
                    if let (Some(runtime), Some(window)) = (owner.runtime.upgrade(), weak.upgrade())
                    {
                        let lang = (owner.appearance)().lang;
                        apply_frame(
                            &window,
                            frame(
                                &runtime,
                                &owner.system_proxy_live,
                                lang,
                                checking.get(),
                                &notice.borrow().display(lang),
                                window.get_proxy_action(),
                                Some(&nodes.borrow()),
                            ),
                        );
                    }
                }
            });
            let host = self.clone();
            let weak = feedback.clone();
            let node_reads = nodes.clone();
            let current_notice = notice.clone();
            let refresh = move || {
                if let (Some(runtime), Some(window)) = (host.runtime.upgrade(), weak.upgrade()) {
                    let appearance = (host.appearance)();
                    let lang = appearance.lang;
                    window.set_dark(appearance.dark);
                    window.set_follow_system_theme(appearance.follows_system_theme());
                    window.set_rtl(lang == Lang::Fa);
                    node_reads.borrow_mut().poll(
                        &runtime,
                        &host.executor,
                        window.get_show_nodes(),
                        window.get_frame().menu.iter().any(|row| row.is_node),
                        crate::commands::speedtest::stoppable_speed_test().is_some(),
                    );
                    apply_frame(
                        &window,
                        frame(
                            &runtime,
                            &host.system_proxy_live,
                            lang,
                            checking.get(),
                            &current_notice.borrow().display(lang),
                            window.get_proxy_action(),
                            Some(&node_reads.borrow()),
                        ),
                    );
                }
            };
            // The pane change is synchronous, including keyboard activation. Don't
            // wait for the next status tick to provide the first row.
            window.on_node_pane({
                let refresh = refresh.clone();
                move |_| refresh()
            });
            window.show().map_err(|error| error.to_string())?;
            let scope = Cell::new(None);
            self.refresh_system_proxy(&runtime, &scope);
            #[cfg(target_os = "macos")]
            let outside_click = OutsideClick::install(feedback.clone());
            let timer = Timer::default();
            let host = self.clone();
            timer.start(TimerMode::Repeated, Duration::from_millis(400), move || {
                if let Some(runtime) = host.runtime.upgrade() {
                    host.refresh_system_proxy(&runtime, &scope);
                }
                refresh();
            });
            OPEN.with_borrow_mut(|open| {
                *open = Some(OpenTray {
                    window,
                    live,
                    _refresh: timer,
                    nodes,
                    notice,
                    selection: TraySelectionFeedback {
                        presentation_id,
                        ..Default::default()
                    },
                    #[cfg(target_os = "macos")]
                    _outside_click: outside_click,
                });
            });
            Ok(())
        })();
        CREATING.set(false);
        initialized
    }

    fn refresh_system_proxy(&self, runtime: &Arc<AppRuntime>, scope: &Cell<Option<Scope>>) {
        if crate::commands::config::PRIVACY_MODE.load(Ordering::Acquire) {
            scope.set(None);
            return;
        }
        let status = runtime.proxy().status();
        let current = Scope::read(&status);
        let demand = if scope.replace(current) != current {
            Demand::Revealed
        } else {
            Demand::Observe
        };
        self.system_proxy_live
            .refresh(runtime, &self.executor, &status, demand);
    }

    #[cfg(any(target_os = "macos", windows))]
    fn keeps_presentation_warm(&self) -> bool {
        self.runtime.upgrade().is_some_and(|runtime| {
            runtime
                .config()
                .with_current(|config| config["keepTrayMenuWarm"].as_bool().unwrap_or(true))
                .unwrap_or(true)
        })
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn reconcile_warm_preference(&self, previous: &Cell<Option<bool>>) {
        let warm = self.keeps_presentation_warm();
        let before = previous.replace(Some(warm));
        if !warm {
            // Reuse quick reopens. Only retire an idle menu on the regular tray
            // tick, never tear it down and recreate it during the same click.
            PARKED.with_borrow_mut(|parked| {
                parked.take_if(|menu| {
                    if before == Some(true) {
                        menu.hidden_at = Instant::now();
                    }
                    menu.hidden_at.elapsed() >= Duration::from_secs(10)
                })
            });
            return;
        }
        if before == Some(true)
            || OPEN.with_borrow(Option::is_some)
            || PARKED.with_borrow(Option::is_some)
        {
            return;
        }
        let creating = CREATING.replace(true);
        let window = open_presentation();
        CREATING.set(creating);
        match window {
            Ok(window) => {
                // The Winit loop registers this inactive window while it is
                // hidden. Only the click path binds data, starts reads or shows it.
                PARKED.with_borrow_mut(|parked| {
                    *parked = Some(ParkedTray {
                        window,
                        hidden_at: Instant::now(),
                    });
                });
            }
            Err(error) => log::debug!("could not prepare the hidden tray presentation: {error}"),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn run_system_menu_action(self: &Arc<Self>, action: MenuAction) {
        let weak = TrayFeedback::default();
        match action {
            MenuAction::ToggleProxy => self.toggle_proxy(true, weak),
            MenuAction::SelectExit(node) => self.select_exit(node, true, weak),
            MenuAction::SpeedTest => self.speed_test(true, weak),
            MenuAction::Routing(mode) => self.routing(mode, true, weak),
            MenuAction::Takeover(mode) => self.takeover(mode, true, weak),
            MenuAction::CheckUpdate => self.check_update(true, weak),
            action => (self.dispatch)(action),
        }
    }

    fn toggle_proxy(self: &Arc<Self>, from_system_menu: bool, weak: TrayFeedback) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let action = DesktopCoreRead::from_status(&runtime.proxy().status()).tray_proxy_action();
        let (intent, label, state) = match action {
            TrayProxyAction::Start => (PageIntent::Connect, key::TRAY_CONNECT, 1),
            TrayProxyAction::Stop => (PageIntent::Disconnect, key::TRAY_DISCONNECT, 2),
            TrayProxyAction::Cancel => (PageIntent::CancelConnect, key::TRAY_CANCEL_STARTUP, 2),
        };
        let revision = if let Some(window) = weak.upgrade() {
            if !proxy_click_admitted(window.get_proxy_action(), action) {
                return;
            }
            let revision = window.get_proxy_action_revision().wrapping_add(1);
            window.set_proxy_action_revision(revision);
            window.set_proxy_action(state);
            window.invoke_operation_notice("".into());
            revision
        } else {
            0
        };
        let host = self.clone();
        drop(self.executor.spawn(async move {
            let result = Box::pin(crate::slint_host::actions::dispatch(&runtime, intent)).await;
            let error = result.err().map(|error| {
                let lang = i18n::runtime_lang(Some(&runtime));
                log::warn!("tray proxy action rejected: {error:?}");
                action_failure(lang, label)
            });
            if from_system_menu {
                if let Some(text) = error {
                    let title = i18n::t(i18n::runtime_lang(Some(&runtime)), label);
                    notify_system_menu(&runtime, &host.executor, title, text);
                }
                return;
            }
            let _ = weak.upgrade_in_event_loop(move |window| {
                if window.get_proxy_action_revision() == revision {
                    window.set_proxy_action(0);
                    window.invoke_operation_notice(error.unwrap_or_default().into());
                }
            });
        }));
    }

    fn select_exit(self: &Arc<Self>, id: String, from_system_menu: bool, weak: TrayFeedback) {
        use crate::runtime::proxy::ExitSelectionSource;
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let host = self.clone();
        drop(self.executor.spawn(async move {
            let mut pending_intent = None;
            let label = match id.as_str() {
                DIRECT_SERVER_ID => key::TRAY_MODE_DIRECT,
                BLOCK_SERVER_ID => key::TRAY_BLOCKED,
                _ => key::TRAY_NODES,
            };
            let (direct, name) = runtime
                .config()
                .with_current(|cfg| {
                    let direct =
                        cfg.get("proxyMode").and_then(serde_json::Value::as_str) == Some("direct");
                    let name = cfg["servers"]
                        .as_array()
                        .and_then(|servers| {
                            servers
                                .iter()
                                .find(|server| server["id"].as_str() == Some(id.as_str()))
                        })
                        .and_then(|server| server["name"].as_str())
                        .map(str::to_owned);
                    (direct, name)
                })
                .unwrap_or_default();
            let (close, notice) = if id == BLOCK_SERVER_ID && direct {
                (false, TrayNotice::Message(key::TRAY_NO_EFFECT_IN_DIRECT))
            } else {
                let source = if from_system_menu {
                    ExitSelectionSource::NativeMenu { action_key: label }
                } else {
                    ExitSelectionSource::TrayOverlay {
                        presentation_id: weak.presentation_id,
                    }
                };
                let result = crate::commands::server::server_switch_with_saved_signal(
                    &runtime,
                    &id,
                    source,
                    || {},
                )
                .await;
                if let Some(receipt) = result
                    .ok()
                    .filter(|reply| reply.success)
                    .and_then(|reply| reply.data)
                {
                    let status = receipt.status();
                    if status == crate::commands::server::ServerSwitchStatus::Superseded {
                        return;
                    }
                    pending_intent = receipt.pending_reconciliation_intent();
                    let (close, notice) = if from_system_menu {
                        (
                            false,
                            crate::app_tray::native_exit_selection_notice(
                                status,
                                receipt.tracks_rejection(),
                            ),
                        )
                    } else {
                        floating_switch_feedback(status)
                    };
                    let notice = notice.map_or(TrayNotice::Empty, |key| TrayNotice::Selection {
                        key,
                        label,
                        name: if from_system_menu { None } else { name },
                    });
                    (close, notice)
                } else {
                    (false, TrayNotice::Failure(label))
                }
            };
            if from_system_menu {
                let lang = i18n::runtime_lang(Some(&runtime));
                notify_system_menu(
                    &runtime,
                    &host.executor,
                    i18n::t(lang, label),
                    notice.display(lang),
                );
                return;
            }
            let _ = weak.upgrade_in_event_loop(move |window| {
                if close {
                    window.invoke_dismiss();
                } else {
                    OPEN.with_borrow(|open| {
                        if let Some(open) = open {
                            if pending_intent.is_none_or(|intent| {
                                open.selection.accepts_pending(
                                    intent,
                                    runtime.proxy().selector_intent_is_current(intent),
                                )
                            }) {
                                open.show_notice(notice, (host.appearance)().lang);
                            }
                        }
                    });
                }
            });
        }));
    }

    fn auto_action(self: &Arc<Self>, target: Option<AutoSelectTarget>, weak: TrayFeedback) {
        let (Some(runtime), Some(window)) = (self.runtime.upgrade(), weak.upgrade()) else {
            return;
        };
        if !window.get_show_nodes() || window.get_auto_busy() {
            return;
        }
        window.set_auto_busy(true);
        drop(self.executor.spawn(async move {
            let lang = i18n::runtime_lang(Some(&runtime));
            let notice = if let Some(target) = target {
                crate::slint_host::actions::select_auto_scope(&runtime, target, lang)
                    .await
                    .unwrap_or_else(|error| error)
            } else {
                runtime.proxy().refresh_native_auto_observation().await;
                ""
            };
            let _ = weak.upgrade_in_event_loop(move |window| {
                OPEN.with_borrow(|open| {
                    if let Some(open) = open {
                        open.nodes.borrow_mut().stop_reading();
                    }
                });
                window.set_auto_busy(false);
                window.invoke_operation_notice(notice.into());
            });
        }));
    }

    fn speed_test(self: &Arc<Self>, from_system_menu: bool, weak: TrayFeedback) {
        use crate::commands::speedtest::{self, NativeSpeedTestClick};
        if speedtest::handle_native_speed_test_click() == NativeSpeedTestClick::StopHandled {
            return;
        }
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        if let Some(window) = weak.upgrade() {
            window.invoke_operation_notice(
                i18n::t(i18n::runtime_lang(Some(&runtime)), "tray.testing").into(),
            );
        }
        let host = self.clone();
        drop(self.executor.spawn(async move {
            let main_running = runtime.proxy().status().running;
            let targets = runtime
                .config()
                .with_current(crate::slint_host::catalog::SlintSavedNodes::project)
                .ok()
                .flatten()
                .map(|saved| {
                    saved
                        .nodes
                        .into_iter()
                        .filter(|node| node.measurable(main_running))
                        .map(|node| node.id)
                        .collect::<Vec<_>>()
                });
            let lang = i18n::runtime_lang(Some(&runtime));
            let notice = match targets {
                None => action_failure(lang, key::TRAY_SPEEDTEST),
                Some(ids) if ids.is_empty() => i18n::t(lang, "tray.noTestableNodes"),
                Some(ids) => {
                    let run = AtomicU64::new(0);
                    let requested: Arc<[String]> = ids.clone().into();
                    let response = Box::pin(speedtest::run_runtime_speed_test(
                        &runtime,
                        Some(ids),
                        false,
                        None,
                        &|event, frame| host.measurements.publish(&run, &requested, event, &frame),
                    ))
                    .await;
                    let notice = if response.success {
                        response.data.as_ref().and_then(|data| {
                            if data["reason"] == "cancelled" {
                                Some(String::new())
                            } else {
                                crate::app_tray::native_speed_test_notice(lang, data)
                            }
                        })
                    } else if response.code.as_deref() == Some(speedtest::CODE_CORE_STARTING) {
                        Some(i18n::t(lang, key::NATIVE_SPEED_TEST_CORE_STARTING))
                    } else {
                        None
                    }
                    .unwrap_or_else(|| action_failure(lang, key::TRAY_SPEEDTEST));
                    let run = run.load(Ordering::Relaxed);
                    if run != 0 {
                        let receipt = response
                            .data
                            .and_then(ManualMeasurementReceipt::from_response);
                        host.measurements.finish(run, receipt);
                    }
                    notice
                }
            };
            if from_system_menu {
                notify_system_menu(
                    &runtime,
                    &host.executor,
                    i18n::t(lang, key::TRAY_SPEEDTEST),
                    notice,
                );
                return;
            }
            let _ = weak
                .upgrade_in_event_loop(move |window| window.invoke_operation_notice(notice.into()));
        }));
    }

    fn routing(self: &Arc<Self>, route: &'static str, from_system_menu: bool, weak: TrayFeedback) {
        let Ok(mode) = serde_json::from_value(serde_json::json!(route)) else {
            return;
        };
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let host = self.clone();
        let intent = self
            .routing_intent
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        drop(self.executor.spawn(async move {
            use crate::app_tray::NativeRoutingMenuEffect::*;
            let current = || host.routing_intent.load(Ordering::SeqCst) == intent;
            let response = {
                // Routing and takeover both prepare their edit from the saved configuration.
                let _serial = crate::commands::config::TAKEOVER_EDIT_SERIAL.lock().await;
                if !current() {
                    return;
                }
                crate::commands::config::config_update_runtime_mode(&runtime, mode).await
            };
            if !current() {
                return;
            }
            let effect = crate::app_tray::native_routing_menu_effect(&response);
            // Keep the diagnostic in the log and the localized notice in the tray.
            match &effect {
                ReportResponseFailure(response) => log::warn!(
                    "tray routing update failed: code={:?}, error={:?}",
                    response.code,
                    response
                        .error
                        .as_deref()
                        .map(polaris_stats_engine::redact::redact_log_secrets),
                ),
                ReportRejected(status) => log::warn!("tray routing update did not save: {status}"),
                _ => {}
            }
            let notice = match effect {
                Silent => return,
                RevealForReview if from_system_menu => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if host.routing_intent.load(Ordering::SeqCst) == intent {
                            dismiss();
                            (host.review)();
                        }
                    });
                    return;
                }
                ReportResponseFailure(_) | ReportRejected(_) if from_system_menu => {
                    let lang = i18n::runtime_lang(Some(&runtime));
                    notify_system_menu(
                        &runtime,
                        &host.executor,
                        i18n::t(lang, key::TRAY_GROUP_MODE),
                        action_failure(lang, key::TRAY_GROUP_MODE),
                    );
                    return;
                }
                _ if from_system_menu => return,
                HotApplied => TrayNotice::Message(tray::routing_key(route)),
                RevealForReview => TrayNotice::Message(key::TRAY_MANAGE_IN_MAIN),
                ReportResponseFailure(_) | ReportRejected(_) => {
                    TrayNotice::Failure(key::TRAY_GROUP_MODE)
                }
            };
            let _ = weak.upgrade_in_event_loop(move |_| {
                if host.routing_intent.load(Ordering::SeqCst) == intent {
                    OPEN.with_borrow(|open| {
                        if let Some(open) = open {
                            open.show_notice(notice, (host.appearance)().lang);
                        }
                    });
                }
            });
        }));
    }

    fn takeover(
        self: &Arc<Self>,
        takeover: &'static str,
        from_system_menu: bool,
        weak: TrayFeedback,
    ) {
        let Ok(mode) = serde_json::from_value(serde_json::json!(takeover)) else {
            return;
        };
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let host = self.clone();
        let intent = crate::app_tray::TAKEOVER_MENU_INTENT.fetch_add(1, Ordering::SeqCst) + 1;
        drop(self.executor.spawn(async move {
            let current = || crate::app_tray::TAKEOVER_MENU_INTENT.load(Ordering::SeqCst) == intent;
            let response = {
                let _serial = crate::commands::config::TAKEOVER_EDIT_SERIAL.lock().await;
                if !current() {
                    return;
                }
                Box::pin(crate::commands::config::apply_native_runtime_takeover_edit(
                    &runtime,
                    mode,
                    || {},
                ))
                .await
            };
            if !current() {
                return;
            }
            let lang = i18n::runtime_lang(Some(&runtime));
            let needs_review = crate::app_tray::native_takeover_requires_review(&response)
                || response
                    .data
                    .as_ref()
                    .is_some_and(|data| data["status"] == "needsManual");
            if needs_review && from_system_menu {
                let _ = slint::invoke_from_event_loop(move || {
                    if crate::app_tray::TAKEOVER_MENU_INTENT.load(Ordering::SeqCst) == intent {
                        dismiss();
                        (host.review)();
                    }
                });
            } else if from_system_menu {
                if !response.success {
                    notify_system_menu(
                        &runtime,
                        &host.executor,
                        i18n::t(lang, key::TRAY_GROUP_TAKEOVER),
                        action_failure(lang, key::TRAY_GROUP_TAKEOVER),
                    );
                }
            } else if let Some(notice) = floating_takeover_notice(lang, &response, needs_review) {
                let _ = weak.upgrade_in_event_loop(move |window| {
                    if crate::app_tray::TAKEOVER_MENU_INTENT.load(Ordering::SeqCst) == intent {
                        window.invoke_operation_notice(notice.into());
                    }
                });
            } else if response.success {
                let _ = weak.upgrade_in_event_loop(|window| window.invoke_dismiss());
            } else {
                let message = action_failure(lang, key::TRAY_GROUP_TAKEOVER);
                let _ = weak.upgrade_in_event_loop(move |window| {
                    window.invoke_operation_notice(message.into())
                });
            }
        }));
    }

    fn check_update(self: &Arc<Self>, from_system_menu: bool, weak: TrayFeedback) {
        let host = self.clone();
        drop(self.executor.spawn(async move {
            use crate::tray::TrayUpdateCheckReceipt;
            let result = host.popup.check_for_update(None).await;
            if from_system_menu {
                if let Some(runtime) = host.runtime.upgrade() {
                    let lang = i18n::runtime_lang(Some(&runtime));
                    let message = match result {
                        Ok(TrayUpdateCheckReceipt::PopupPresented) => return,
                        Ok(TrayUpdateCheckReceipt::NoUpdate) => key::TRAY_NO_UPDATE_AVAILABLE,
                        Err(error) => error.message_key(),
                    };
                    notify_system_menu(
                        &runtime,
                        &host.executor,
                        i18n::t(lang, key::NATIVE_UPDATE_NOTIFY_TITLE),
                        i18n::t(lang, message),
                    );
                }
            } else {
                let status = match result {
                    Ok(TrayUpdateCheckReceipt::NoUpdate) => 0,
                    Ok(TrayUpdateCheckReceipt::PopupPresented) => 1,
                    Err(error) => {
                        log::debug!("tray update check failed: {error:?}");
                        -1
                    }
                };
                let _ =
                    weak.upgrade_in_event_loop(move |window| window.invoke_update_result(status));
            }
        }));
    }
}

/// The Linux system menu has no on-screen notice area. Keep result delivery
/// independent of the business transaction and the main window visibility.
pub(crate) fn lock_now(runtime: &AppRuntime, lang: Lang) -> Result<(), &'static str> {
    match crate::commands::config::set_runtime_privacy_mode(runtime.config(), true, || {}) {
        Ok(reply) if reply.success => Ok(()),
        Ok(reply) if reply.code.as_deref() == Some("PRIVACY_NEEDS_CREDENTIAL") => Err(
            crate::slint_host::locale_catalog(lang)["settings"]["general"]
                ["privacyNeedsCredential"]
                .as_str()
                .unwrap_or_default(),
        ),
        _ => Err(words(lang, "errors", "operationFailed")),
    }
}

pub(crate) fn notify_system_menu(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    title: String,
    body: String,
) {
    #[cfg(target_os = "linux")]
    {
        if body.is_empty() {
            return;
        }
        let runtime = Arc::downgrade(runtime);
        drop(executor.spawn_blocking(move || {
            let Some(runtime) = runtime.upgrade() else {
                return;
            };
            let enabled = runtime
                .config()
                .with_current(|config| config["desktopNotifications"].as_bool().unwrap_or(true))
                .unwrap_or(false);
            if enabled {
                if let Err(error) = send_linux_notification(&title, &body) {
                    log::warn!("native tray notification unavailable: {error}");
                }
            }
        }));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (runtime, executor, title, body);
}

fn tray_keyboard_target(
    enabled: impl Iterator<Item = i32>,
    current: i32,
    movement: i32,
) -> Option<i32> {
    let mut enabled = enabled.peekable();
    match movement {
        -2 => enabled.next(),
        2 => enabled.last(),
        -1 if current < 0 => enabled.last(),
        -1 => {
            let previous = enabled.by_ref().next_if(|index| *index < current);
            match previous {
                Some(mut previous) => {
                    while let Some(index) = enabled.next_if(|index| *index < current) {
                        previous = index;
                    }
                    Some(previous)
                }
                None => enabled.last(),
            }
        }
        1 => {
            let first = enabled.peek().copied();
            enabled.find(|index| *index > current).or(first)
        }
        _ => None,
    }
}

fn proxy_click_admitted(pending: i32, observed: TrayProxyAction) -> bool {
    pending == 0 || (pending == 1 && observed == TrayProxyAction::Cancel)
}

fn action_failure(lang: Lang, label: &str) -> String {
    i18n::t(lang, key::TRAY_ACTION_FAILED)
        .replace("{{action}}", &i18n::t(lang, label))
        .replace("{{detail}}", &i18n::t(lang, "tray.actionFailedDetail"))
}

fn floating_switch_feedback(
    status: crate::commands::server::ServerSwitchStatus,
) -> (bool, Option<&'static str>) {
    use crate::commands::server::ServerSwitchStatus::*;
    match status {
        Applied => (true, None),
        NotRunning | Superseded => (false, None),
        Pending => (false, Some(key::TRAY_SWITCH_PENDING)),
        Unconfirmed => (false, Some(key::TRAY_SWITCH_UNCONFIRMED)),
        Deferred => (false, Some(key::TRAY_SWITCH_REQUIRES_APPLY)),
        Rejected => (false, Some("tray.actionFailedDetail")),
    }
}

fn floating_takeover_notice(
    lang: Lang,
    reply: &crate::response::ApiResponse<serde_json::Value>,
    needs_review: bool,
) -> Option<String> {
    let corrected = reply
        .data
        .as_ref()
        .is_some_and(|data| data["corrected"] == true);
    let guidance = if needs_review {
        Some(key::TRAY_MANAGE_IN_MAIN)
    } else if reply
        .data
        .as_ref()
        .is_some_and(|data| data["autoRebuilt"] == true)
    {
        Some("tray.reconnectScheduled")
    } else {
        None
    };
    let message = [corrected.then_some("tray.fakeIpAutoEnabled"), guidance]
        .into_iter()
        .flatten()
        .map(|key| i18n::t(lang, key))
        .collect::<Vec<_>>()
        .join(" ");
    (!message.is_empty()).then_some(message)
}

fn open_presentation() -> Result<TrayPresentation, String> {
    #[cfg(any(target_os = "macos", windows))]
    if let Some(parked) = PARKED.with_borrow_mut(Option::take) {
        return Ok(parked.window);
    }
    let menu = TrayPresentation::new().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    i_slint_core::window::WindowInner::from_pub(menu.window())
        .window_adapter()
        .renderer()
        .prefer_small_allocations();
    Ok(menu)
}

fn dismiss() {
    let Some(open) = OPEN.with_borrow_mut(Option::take) else {
        return;
    };
    open.live.store(false, Ordering::Release);
    open.nodes.borrow_mut().stop_reading();
    let hidden_at = Instant::now();
    LAST_DISMISS.set(Some(hidden_at));
    if let Err(error) = open.window.hide() {
        log::warn!("could not close tray: {error}");
    } else {
        #[cfg(any(target_os = "macos", windows))]
        {
            open.window.invoke_operation_notice("".into());
            open.window.set_frame(TrayFrame::default());
            PARKED.with_borrow_mut(|parked| {
                *parked = Some(ParkedTray {
                    window: open.window,
                    hidden_at,
                })
            });
        }
    }
}

fn apply_frame(window: &TrayPresentation, next: TrayFrame) {
    let previous = window.get_frame();
    let equal = |left: &ModelRc<TrayRow>, right: &ModelRc<TrayRow>| {
        left.row_count() == right.row_count()
            && left.iter().zip(right.iter()).all(|(a, b)| {
                a.name == b.name
                    && a.detail == b.detail
                    && a.latency == b.latency
                    && a.action == b.action
                    && a.focus_id == b.focus_id
                    && a.checked == b.checked
                    && a.enabled == b.enabled
                    && a.heading == b.heading
                    && a.auto == b.auto
                    && a.group == b.group
                    && a.group_rows == b.group_rows
                    && a.is_node == b.is_node
                    && a.flag == b.flag
                    && a.protocol == b.protocol
            })
    };
    if previous.status != next.status
        || previous.description != next.description
        || previous.has_exit_ip != next.has_exit_ip
        || previous.notice != next.notice
        || previous.tone != next.tone
        || !equal(&previous.menu, &next.menu)
        || !equal(&previous.nodes, &next.nodes)
    {
        window.refresh_frame(next);
    }
}

fn frame(
    runtime: &AppRuntime,
    system_proxy_live: &SystemProxyLive,
    lang: Lang,
    checking: bool,
    notice: &str,
    proxy_action: i32,
    node_view: Option<&TrayNodesView>,
) -> TrayFrame {
    let observations = node_view.and_then(|view| view.current_report(runtime));
    let measurements = observations.and_then(|report| report.measurements.as_ref());
    let now = crate::runtime::subscription_scheduler::now_ms();
    let (source, status) = read_native_tray_menu_model(runtime, || lang, measurements, now);
    let state = DesktopCoreRead::from_status(&status);
    let text = |key| i18n::t(lang, key);
    let row = |name: String, action: String, enabled, checked| TrayRow {
        name: name.into(),
        action: action.into(),
        enabled,
        checked,
        ..TrayRow::default()
    };
    let heading = |name: String| TrayRow {
        name: name.into(),
        heading: true,
        ..TrayRow::default()
    };
    let selected = source.selected_server_id.as_deref();
    let node_name = |id: &str| {
        source
            .node_groups
            .iter()
            .flat_map(|group| group.nodes.iter())
            .find(|node| node.id == id)
            .map(|node| node.name.clone())
    };
    let (description, has_exit_ip) = crate::commands::config::project_unlocked_ui_view(|| {
        let name = match selected {
            Some(DIRECT_SERVER_ID) => text(key::TRAY_MODE_DIRECT),
            Some(BLOCK_SERVER_ID) => text(key::TRAY_BLOCKED),
            Some(id) => node_name(id).unwrap_or_else(|| text("tray.noNode")),
            None => text("tray.noNode"),
        };
        let exit = crate::commands::misc::peek_native_exit_ip(status.running);
        Ok::<_, std::convert::Infallible>(Some(match exit {
            Some(ip) => (format!("{name} · \u{2066}{ip}\u{2069}"), true),
            None => (name, false),
        }))
    })
    .ok()
    .flatten()
    .unwrap_or_default();
    let observation = |id: &str| tray_node_measurement(measurements, &status, id);
    let node_detail = |id: &str| -> (String, TrayLatency) {
        match observation(id) {
            Some(Measurement::Measured {
                milliseconds,
                expires_at,
            }) if *expires_at > now => {
                let level = match *milliseconds {
                    0..=79 => TrayLatency::Fast,
                    80..=149 => TrayLatency::Medium,
                    150..=299 => TrayLatency::Slow,
                    _ => TrayLatency::Failed,
                };
                (format!("{milliseconds} ms"), level)
            }
            Some(Measurement::Failed {
                timed_out,
                expires_at,
            }) if *expires_at > now => (
                if *timed_out {
                    words(lang, "nodes", "timeout")
                } else {
                    words(lang, "measurement", "failed")
                }
                .into(),
                TrayLatency::Failed,
            ),
            Some(Measurement::Skipped(_)) => (
                words(lang, "measurement", "notIncluded").into(),
                TrayLatency::None,
            ),
            Some(Measurement::Paused) => (
                words(lang, "measurement", "paused").into(),
                TrayLatency::None,
            ),
            Some(Measurement::Unconfirmed) => (
                words(lang, "measurement", "unavailable").into(),
                TrayLatency::None,
            ),
            Some(
                Measurement::Measured { .. } | Measurement::Failed { .. } | Measurement::Expired,
            ) => (
                words(lang, "measurement", "expired").into(),
                TrayLatency::None,
            ),
            Some(Measurement::Unmeasured) => (
                words(lang, "measurement", "unmeasured").into(),
                TrayLatency::None,
            ),
            None => (String::new(), TrayLatency::None),
        }
    };
    let node_row = |id: &str, name: String| {
        let (detail, latency) = node_detail(id);
        TrayRow {
            detail: detail.into(),
            latency,
            is_node: true,
            flag: node_flag(&name).unwrap_or_else(fallback_flag),
            protocol: observations
                .and_then(|report| report.protocols.get(id))
                .map(String::as_str)
                .unwrap_or_default()
                .into(),
            ..row(
                name,
                format!("{MENU_ID_SELECT}{id}"),
                true,
                selected == Some(id),
            )
        }
    };
    let has_real_nodes = !source.node_groups.is_empty();
    let startable = has_real_nodes || matches!(selected, Some(DIRECT_SERVER_ID | BLOCK_SERVER_ID));
    let action = state.tray_proxy_action();
    let label = match action {
        TrayProxyAction::Start => key::TRAY_CONNECT,
        TrayProxyAction::Stop => key::TRAY_DISCONNECT,
        TrayProxyAction::Cancel => key::TRAY_CANCEL_STARTUP,
    };
    let add = |name, action: &str, enabled| {
        let mut item = row(text(name), action.to_owned(), enabled, false);
        // These command IDs are reused for opposite actions. The translation
        // key identifies what was offered independently of the display language.
        if matches!(action, "tray_toggle" | "tray_speed_test") {
            item.focus_id = name.into();
        }
        item
    };
    let mut menu = vec![add(
        label,
        "tray_toggle",
        proxy_click_admitted(proxy_action, action)
            && (action != TrayProxyAction::Start || startable),
    )];
    let recent = if matches!(selected, Some(DIRECT_SERVER_ID | BLOCK_SERVER_ID)) {
        Vec::new()
    } else {
        let history = runtime
            .config()
            .with_current(|config| {
                config
                    .get("recentServerIds")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .filter(|id| selected != Some(*id))
                    .take(3)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        selected
            .into_iter()
            .chain(history.iter().map(String::as_str))
            .take(3)
            .filter_map(|id| node_name(id).map(|name| (id.to_owned(), name)))
            .collect()
    };
    menu.push(heading(if recent.is_empty() {
        text(key::TRAY_NODES)
    } else {
        text("tray.nodesRecent")
    }));
    menu.extend(recent.into_iter().map(|(id, name)| node_row(&id, name)));
    menu.push(row(text("tray.allNodes"), "@nodes".into(), true, false));
    menu.push(heading(text(key::TRAY_GROUP_MODE)));
    menu.extend(tray::ROUTING_MODES.into_iter().map(|mode| {
        row(
            text(tray::routing_key(mode)),
            format!("{MENU_ID_ROUTING}{mode}"),
            true,
            source.mode == mode,
        )
    }));
    menu.push(heading(text(key::TRAY_GROUP_TAKEOVER)));
    menu.extend(tray::TAKEOVER_KINDS.into_iter().map(|mode| {
        row(
            text(tray::takeover_key(mode)),
            format!("{MENU_ID_TAKEOVER}{mode}"),
            true,
            source.mode_type == mode,
        )
    }));
    menu.extend([
        add(
            if source.speed_testing {
                key::TRAY_STOP_SPEEDTEST
            } else {
                key::TRAY_SPEEDTEST
            },
            "tray_speed_test",
            source.speed_testing || (has_real_nodes && !source.starting),
        ),
        add(key::TRAY_OPEN_MAIN, "tray_show", true),
        add(key::TRAY_OPEN_SETTINGS, "tray_settings", true),
        if checking {
            row(
                text("tray.checking"),
                "tray_check_update".into(),
                false,
                false,
            )
        } else {
            add(key::TRAY_CHECK_UPDATE, "tray_check_update", true)
        },
        add(key::TRAY_LOCK_NOW, "tray_lock", true),
        add(key::TRAY_LIGHTWEIGHT, "tray_lightweight", true),
        add(key::TRAY_QUIT, "tray_quit", true),
    ]);
    let (label, tone) = match state.tray_icon_state() {
        TrayState::Idle => (key::TRAY_STATUS_DISCONNECTED, 0),
        TrayState::Connected if system_proxy_live.degraded(&status) => {
            (key::TRAY_STATUS_PROXY_INACTIVE, 3)
        }
        TrayState::Connected => (key::TRAY_STATUS_CONNECTED, 1),
        TrayState::Connecting => (key::TRAY_STATUS_CONNECTING, 2),
        TrayState::Error => (key::TRAY_STATUS_ERROR, 3),
    };
    let mut result = TrayFrame {
        status: text(label).into(),
        tone,
        description: description.into(),
        has_exit_ip,
        notice: notice.into(),
        menu: ModelRc::new(VecModel::from(menu)),
        nodes: ModelRc::default(),
    };
    // Keep the tray itself warm without decoding flags and projecting every
    // expanded group while only the top-level menu is visible.
    let Some(node_view) = node_view.filter(|view| view.showing_nodes) else {
        return result;
    };
    let can_block = source.mode != "direct";
    let mut block = row(
        text(key::TRAY_BLOCKED),
        format!("{MENU_ID_SELECT}{BLOCK_SERVER_ID}"),
        can_block,
        selected == Some(BLOCK_SERVER_ID),
    );
    if !can_block {
        block.detail = text(key::TRAY_NO_EFFECT_IN_DIRECT).into();
    }
    let mut nodes = vec![
        row(
            words(lang, "mobileActions", "back").into(),
            "@back".into(),
            true,
            false,
        ),
        row(
            text(key::TRAY_MODE_DIRECT),
            format!("{MENU_ID_SELECT}{DIRECT_SERVER_ID}"),
            true,
            selected == Some(DIRECT_SERVER_ID),
        ),
        block,
    ];
    let auto_group = |target: AutoSelectTarget| {
        let selected = &source.auto.selected;
        let actual = observations
            .filter(|_| status.running)
            .and_then(|report| {
                let cached = &report.auto;
                cached
                    .native_auto_groups
                    .iter()
                    .find(|group| group.target == target && group.confirmed)
            })
            .and_then(|group| group.actual_server_id.as_deref())
            .and_then(node_name);
        let detail = if let Some(name) = actual {
            format!("{name} · {}", words(lang, "autoSelect", "tcpNode"))
        } else {
            words(lang, "autoSelect", "pendingNode").into()
        };
        let same_scope = selected.as_ref() == Some(&target);
        let action = format!("@auto:{}", serde_json::to_string(&target).ok()?);
        Some(TrayRow {
            detail: detail.into(),
            auto: true,
            ..row(source.auto.label(lang, &target), action, true, same_scope)
        })
    };
    if !source.auto.groups.is_empty() {
        nodes.extend(auto_group(AutoSelectTarget::Global));
        if source.auto.manual_at_top() {
            nodes.extend(auto_group(AutoSelectTarget::Manual));
        }
    }
    let mut has_management_link = false;
    for group in &source.node_groups {
        let (label, target) = match &group.label {
            TrayMenuGroupLabel::Manual => (text(key::TRAY_GROUP_MANUAL), AutoSelectTarget::Manual),
            TrayMenuGroupLabel::Mesh => (text(key::TRAY_GROUP_MESH), AutoSelectTarget::Mesh),
            TrayMenuGroupLabel::Subscription { id, name } => (
                name.clone(),
                AutoSelectTarget::Subscription {
                    subscription_id: id.clone(),
                },
            ),
        };
        let default_open = group
            .nodes
            .iter()
            .any(|node| selected == Some(node.id.as_str()));
        let expanded = node_view.group_is_open(&target, default_open);
        let Some(encoded) = serde_json::to_string(&target).ok() else {
            continue;
        };
        let header = nodes.len();
        nodes.push(TrayRow {
            group: true,
            detail: group.total.to_string().into(),
            ..row(label, format!("@group:{encoded}"), true, expanded)
        });
        if expanded {
            if group.truncated() {
                has_management_link = true;
                nodes.push(TrayRow {
                    focus_id: format!("tray_manage_nodes:{encoded}").into(),
                    ..add(key::TRAY_MANAGE_IN_MAIN, "tray_manage_nodes", true)
                });
            }
            if source.auto.groups.contains(&target) {
                nodes.extend(auto_group(target));
            }
            nodes.extend(
                group
                    .nodes
                    .iter()
                    .map(|node| node_row(&node.id, node.name.clone())),
            );
            // A truncated group moves the management link from the footer.
            // Count its rendered rows, including any automatic-selection row.
            nodes[header].group_rows = (nodes.len() - header - 1) as i32;
        }
    }
    if !source.auto.groups.is_empty() && status.running {
        nodes.push(TrayRow {
            auto: true,
            ..row(
                words(lang, "autoSelect", "refresh").into(),
                "@auto-refresh".into(),
                true,
                false,
            )
        });
    }
    if !has_management_link {
        nodes.push(add(key::TRAY_MANAGE_IN_MAIN, "tray_manage_nodes", true));
    }
    result.nodes = ModelRc::new(VecModel::from(nodes));
    result
}

#[cfg(test)]
mod presentation_tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn tray_only_projects_full_node_rows_while_the_pane_is_open() {
        let dir = crate::test_support::TestDir::new("tray-node-pane-");
        let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
        let mut config = runtime.config().load_full().unwrap();
        config["servers"] = serde_json::json!([{
            "id": "local", "name": "Local", "address": "127.0.0.1",
            "port": 1080, "protocol": "socks"
        }]);
        runtime.config().save_full(&config).unwrap();
        crate::commands::server::server_switch_core(
            runtime.config(),
            "local",
            |_| Ok(()),
            || runtime.proxy().register_selector_intent(),
        )
        .unwrap();
        let live = SystemProxyLive::default();
        let render =
            |view: &TrayNodesView| frame(&runtime, &live, Lang::EnUS, false, "", 0, Some(view));
        let mut view = TrayNodesView::default();
        for open in [false, true, false, true] {
            view.set_node_pane(open);
            let projected = render(&view);
            let selected = |r: TrayRow| r.is_node && r.checked && r.name == "Local";
            assert!(projected.menu.iter().any(selected));
            assert_eq!(projected.nodes.row_count() > 0, open);
            assert_eq!(projected.nodes.iter().any(selected), open);
        }
    }

    #[test]
    fn native_tray_keeps_group_choices_and_seeds_only_new_groups() {
        let mut view = TrayNodesView::default();
        let manual = AutoSelectTarget::Manual;
        let mesh = AutoSelectTarget::Mesh;
        let added = AutoSelectTarget::Subscription {
            subscription_id: "added".into(),
        };
        view.set_node_pane(true);
        assert!(view.group_is_open(&manual, true));
        assert!(!view.group_is_open(&mesh, false));
        let rows = ModelRc::new(VecModel::from(vec![TrayRow {
            action: format!("@group:{}", serde_json::to_string(&manual).unwrap()).into(),
            checked: true,
            ..Default::default()
        }]));
        view.toggle_group(&rows, manual.clone());
        view.toggle_group(&rows, mesh.clone());
        assert!(!view.group_is_open(&manual, true));
        assert!(view.group_is_open(&mesh, false));
        assert!(view.group_is_open(&added, true));
        assert!(view.group_is_open(&added, false));
        view.set_node_pane(false);
        view.set_node_pane(true);
        assert!(view.group_is_open(&manual, true));
        assert!(!view.group_is_open(&mesh, false));
    }

    #[test]
    fn native_tray_relocalizes_an_existing_switch_receipt() {
        use crate::commands::server::ServerSwitchStatus;

        for status in [ServerSwitchStatus::Pending, ServerSwitchStatus::Unconfirmed] {
            let (dismiss, key) = floating_switch_feedback(status);
            assert!(!dismiss);
            let key = key.unwrap();
            let notice = TrayNotice::Selection {
                key,
                label: key::TRAY_NODES,
                name: Some("Fixture node".into()),
            };
            let zh = notice.display(Lang::ZhCN);
            let en = notice.display(Lang::EnUS);
            assert_ne!(zh, en);
            assert!(zh.contains("Fixture node"));
            assert!(en.contains("Fixture node"));
        }
    }

    #[test]
    fn native_tray_delayed_rejection_only_replaces_the_current_open_receipt() {
        let feedback = TraySelectionFeedback {
            presentation_id: 4,
            ..Default::default()
        };
        assert!(feedback.accepts_pending(12, true));
        assert!(!feedback.reject(3, 12, true));
        assert!(!feedback.reject(4, 11, false));
        assert!(feedback.reject(4, 12, true));
        assert!(!feedback.accepts_pending(12, true));
        assert!(!feedback.reject(4, 12, true));
        assert!(feedback.accepts_pending(13, true));
    }
}
