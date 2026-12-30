//! Polaris desktop auxiliary surfaces, attached to the admitted process runtime.

pub(crate) mod update_install;
pub(crate) mod update_popup;

pub(crate) mod dashboard;
pub(crate) mod tray;
mod tray_system;

use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use polaris_application_ui::window_theme::SavedWindowTheme;
use polaris_system_integration::tray_overlay::TrayMainTarget;
#[cfg(not(target_os = "macos"))]
use polaris_updater::popup::placement::PhysicalPopupMonitor;
use serde_json::Value;
use slint::winit_030::winit::event_loop::ActiveEventLoop;
#[cfg(not(target_os = "macos"))]
use slint::winit_030::winit::monitor::MonitorHandle;
use slint::winit_030::winit::window::{Theme, Window, WindowAttributes};
use slint::winit_030::WinitWindowAccessor;
use slint::ComponentHandle;

use crate::app_tray::MenuAction;
use crate::exit_lifecycle::ExitKind;
use crate::i18n::Lang;
use crate::slint_host::desktop::{MainWindowSlot, Product};

pub(crate) fn window_attributes(attrs: WindowAttributes) -> WindowAttributes {
    tray::window_attributes(update_popup::window_attributes(attrs))
}

pub(crate) fn focus_existing_window(window: &Window) {
    #[cfg(target_os = "linux")]
    {
        use slint::winit_030::winit::{
            platform::wayland::WindowExtWayland, window::UserAttentionType,
        };

        // On Wayland Winit sends an xdg-activation request for attention.
        // Neither focus_window nor set_minimized(false) activates a surface.
        if window.xdg_toplevel().is_some() {
            if !window.has_focus() {
                window.request_user_attention(Some(UserAttentionType::Informational));
            }
            return;
        }
    }
    if window.is_minimized() == Some(true) {
        window.set_minimized(false);
    }
    window.focus_window();
}

#[cfg(target_os = "linux")]
pub(crate) struct LinuxWindowEvents {
    pub software: bool,
}

#[cfg(target_os = "linux")]
impl slint::winit_030::CustomApplicationHandler for LinuxWindowEvents {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) -> slint::winit_030::EventResult {
        use slint::winit_030::winit::platform::wayland::ActiveEventLoopExtWayland;

        // Slint calls this before realizing the windows queued at startup.
        // Both Linux packages install the launcher as Polaris.desktop.
        if event_loop.is_wayland() {
            if let Err(error) = slint::set_xdg_app_id("Polaris") {
                log::warn!("Could not set the Wayland application ID: {error}");
            }
        }
        slint::winit_030::EventResult::Propagate
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _: slint::winit_030::winit::window::WindowId,
        _: Option<&Window>,
        window: Option<&slint::Window>,
        event: &slint::winit_030::winit::event::WindowEvent,
    ) -> slint::winit_030::EventResult {
        use i_slint_core::lengths::{logical_size_from_api, LogicalRect};
        use slint::winit_030::winit::{event::WindowEvent, platform::x11::ActiveEventLoopExtX11};

        // X11 can discard the window pixels on minimize while Skia's software
        // buffer still reports a valid age. Repaint once when exposed again.
        if self.software && matches!(event, WindowEvent::Occluded(false)) && event_loop.is_x11() {
            if let Some(window) = window {
                let size = window.size().to_logical(window.scale_factor());
                let rect = LogicalRect::from_size(logical_size_from_api(size));
                let adapter = i_slint_core::window::WindowInner::from_pub(window).window_adapter();
                adapter.renderer().mark_dirty_region(rect.into());
                window.request_redraw();
            }
        }
        slint::winit_030::EventResult::Propagate
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DesktopAppearance {
    lang: Lang,
    theme: SavedWindowTheme,
    dark: bool,
}

impl DesktopAppearance {
    fn language_and_dark(self) -> (Lang, bool) {
        (self.lang, self.dark)
    }

    fn follows_system_theme(self) -> bool {
        self.theme == SavedWindowTheme::System
    }
}

pub(crate) type PopupPositionLookup =
    Box<dyn Fn(&ActiveEventLoop, (u32, u32)) -> Option<(i32, i32)> + Send + Sync>;

pub(crate) struct DesktopExtraPorts {
    pub(crate) version: String,
    pub(crate) app_cache_dir: PathBuf,
    appearance: Arc<dyn Fn() -> DesktopAppearance + Send + Sync>,
    pub(crate) popup_position: PopupPositionLookup,
    pub(crate) open_releases: Arc<dyn Fn(String) -> Result<(), String> + Send + Sync>,
    pub(crate) navigate: Arc<dyn Fn(TrayMainTarget) + Send + Sync>,
    pub(crate) tray_action: Arc<dyn Fn(MenuAction) + Send + Sync>,
}

impl DesktopExtraPorts {
    pub(crate) fn new(
        product: &Product,
        weak_window: MainWindowSlot,
        app_cache_dir: PathBuf,
        open_releases: impl Fn(String) -> Result<(), String> + Send + Sync + 'static,
        navigate: impl Fn(TrayMainTarget) + Send + Sync + 'static,
        tray_action: impl Fn(MenuAction) + Send + Sync + 'static,
    ) -> Self {
        let runtime = Arc::downgrade(&product.runtime);
        let appearance_window = weak_window.clone();
        let last_system_dark = AtomicBool::default();
        let appearance = Arc::new(move || {
            let runtime = runtime.upgrade();
            let lang = crate::i18n::runtime_lang(runtime.as_deref());
            let saved = runtime
                .as_deref()
                .and_then(|runtime| {
                    runtime
                        .config()
                        .with_current(|config| {
                            SavedWindowTheme::from_saved(
                                config.get("uiTheme").and_then(Value::as_str),
                            )
                        })
                        .ok()
                })
                .unwrap_or(SavedWindowTheme::System);
            let dark = match saved {
                SavedWindowTheme::Dark => true,
                SavedWindowTheme::Light => false,
                SavedWindowTheme::System => {
                    let observed = appearance_window
                        .lock()
                        .ok()
                        .and_then(|weak| weak.upgrade())
                        .and_then(|ui| {
                            ui.window()
                                .with_winit_window(|window| window.theme())
                                .flatten()
                        });
                    if let Some(theme) = observed {
                        last_system_dark.store(theme == Theme::Dark, Ordering::Relaxed);
                    }
                    last_system_dark.load(Ordering::Relaxed)
                }
            };
            DesktopAppearance {
                lang,
                theme: saved,
                dark,
            }
        });
        #[cfg(target_os = "macos")]
        let popup_position = Box::new(move |_: &ActiveEventLoop, (width, _)| {
            macos_popup_position(&weak_window, width)
        });
        #[cfg(not(target_os = "macos"))]
        let popup_position = Box::new(move |loop_: &ActiveEventLoop, size| {
            let main = weak_window
                .lock()
                .ok()
                .and_then(|weak| weak.upgrade())
                .and_then(|ui| {
                    ui.window()
                        .with_winit_window(|window| window.current_monitor())
                        .flatten()
                });
            main.or_else(|| loop_.primary_monitor())
                .or_else(|| loop_.available_monitors().next())
                .and_then(|monitor| {
                    #[cfg(windows)]
                    {
                        use slint::winit_030::winit::platform::windows::MonitorHandleExtWindows;

                        let work = windows_work_area(monitor.hmonitor() as _)?;
                        polaris_updater::popup::placement::physical_popup_position_from_corner(
                            (f64::from(work.right), f64::from(work.bottom)),
                            size,
                            monitor.scale_factor(),
                        )
                    }
                    #[cfg(not(windows))]
                    popup_monitor(monitor).physical_popup_position(size)
                })
        });
        Self {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            app_cache_dir,
            appearance,
            popup_position,
            open_releases: Arc::new(open_releases),
            navigate: Arc::new(navigate),
            tray_action: Arc::new(tray_action),
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_popup_position(weak_window: &MainWindowSlot, width: u32) -> Option<(i32, i32)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSScreen, NSView};
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    // AppKit lists the desktop coordinate origin first, regardless of focus.
    let primary = NSScreen::screens(MainThreadMarker::new()?).firstObject()?;
    let screen = weak_window
        .lock()
        .ok()
        .and_then(|weak| weak.upgrade())
        .and_then(|ui| {
            ui.window()
                .with_winit_window(|window| {
                    let handle = window.window_handle().ok()?;
                    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                        return None;
                    };
                    // SAFETY: Winit keeps this NSView alive during the borrow on the main thread.
                    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
                    view.window()?.screen()
                })
                .flatten()
        });
    let corner = screen.as_deref().unwrap_or(&primary).visibleFrame().max();
    polaris_updater::popup::placement::macos_popup_position(
        (corner.x, corner.y),
        primary.frame().max().y,
        width,
    )
}

#[cfg(not(target_os = "macos"))]
fn popup_monitor(monitor: MonitorHandle) -> PhysicalPopupMonitor {
    let origin = monitor.position();
    let size = monitor.size();
    PhysicalPopupMonitor {
        left: origin.x,
        top: origin.y,
        width: size.width,
        height: size.height,
        scale: monitor.scale_factor(),
    }
}

#[cfg(not(target_os = "macos"))]
fn tray_anchor(
    loop_: &ActiveEventLoop,
    icon: polaris_system_integration::tray_overlay::placement::PhysicalRect,
) -> Option<tray::TrayAnchor> {
    let x = icon.x + icon.w / 2.0;
    let y = icon.y + icon.h / 2.0;
    let monitor = loop_
        .available_monitors()
        .find(|monitor| {
            let origin = monitor.position();
            let size = monitor.size();
            x >= f64::from(origin.x)
                && x < f64::from(origin.x) + f64::from(size.width)
                && y >= f64::from(origin.y)
                && y < f64::from(origin.y) + f64::from(size.height)
        })
        .or_else(|| loop_.primary_monitor())
        .or_else(|| loop_.available_monitors().next())?;
    let monitor = popup_monitor(monitor);
    let screen = polaris_system_integration::tray_overlay::placement::ScreenArea::from_origin_size(
        (monitor.left, monitor.top),
        (monitor.width, monitor.height),
    );
    #[cfg(windows)]
    let work = tray_work_area(icon).unwrap_or(screen);
    #[cfg(not(windows))]
    let work = screen;
    Some(tray::TrayAnchor {
        icon,
        screen,
        work,
        scale: monitor.scale,
    })
}

#[cfg(windows)]
fn tray_work_area(
    icon: polaris_system_integration::tray_overlay::placement::PhysicalRect,
) -> Option<polaris_system_integration::tray_overlay::placement::ScreenArea> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    let point = POINT {
        x: (icon.x + icon.w / 2.0) as i32,
        y: (icon.y + icon.h / 2.0) as i32,
    };
    windows_work_area(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) })
}

#[cfg(windows)]
fn windows_work_area(
    handle: windows_sys::Win32::Graphics::Gdi::HMONITOR,
) -> Option<polaris_system_integration::tray_overlay::placement::ScreenArea> {
    use polaris_system_integration::tray_overlay::placement::ScreenArea;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};

    let mut monitor = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..unsafe { std::mem::zeroed() }
    };
    // The monitor handle and stack MONITORINFO are only borrowed by GetMonitorInfoW.
    let read = unsafe { GetMonitorInfoW(handle, &mut monitor) };
    let work = monitor.rcWork;
    let area = ScreenArea {
        left: work.left,
        top: work.top,
        right: work.right,
        bottom: work.bottom,
    };
    (read != 0 && area.is_usable()).then_some(area)
}

pub(crate) struct DesktopExtras {
    pub(crate) system_proxy_live: Arc<crate::slint_host::system_proxy_live::SystemProxyLive>,
    // The OS registration lives as long as the process UI, even when the main
    // Slint window's presentation and subscriptions are released.
    _system_tray: Option<tray_system::SystemTray>,
    _tray: Arc<tray::TrayHost>,
    _install_product: Arc<Product>,
    pub(crate) dashboard: Arc<dashboard::DashboardHost>,
    pub(crate) popup: Arc<update_popup::PopupHost>,
}

impl DesktopExtras {
    pub(crate) fn install(product: &Product, ports: DesktopExtraPorts) -> Self {
        let appearance = ports.appearance.clone();
        let install_product = Arc::new(product.clone());
        let popup = Arc::new(update_popup::PopupHost {
            runtime: Arc::downgrade(&product.runtime),
            install_product: Arc::downgrade(&install_product),
            executor: product.executor.clone(),
            version: ports.version,
            app_cache_dir: ports.app_cache_dir,
            open_releases: ports.open_releases,
            appearance,
            position: ports.popup_position,
            presenting: tokio::sync::Mutex::new(()),
        });
        let appearance = ports.appearance.clone();
        let authentication_host = product.clone();
        let mesh_host = product.clone();
        let taildrop_host = product.clone();
        let dashboard = Arc::new(dashboard::DashboardHost::new(
            Arc::downgrade(&product.runtime),
            product.executor.clone(),
            move || appearance().language_and_dark(),
            move |key| authentication_host.focus_vpn_auth(key),
            move |id, generation| mesh_host.focus_tailscale(id, generation),
            move |id, generation, peer| taildrop_host.focus_taildrop(id, generation, peer),
        ));
        let host = product.clone();
        let review_host = product.clone();
        let appearance = ports.appearance;
        let system_proxy_live =
            Arc::new(crate::slint_host::system_proxy_live::SystemProxyLive::default());
        let tray = Arc::new(tray::TrayHost {
            system_proxy_live: system_proxy_live.clone(),
            runtime: Arc::downgrade(&product.runtime),
            executor: product.executor.clone(),
            popup: popup.clone(),
            appearance,
            review: Box::new(move || {
                let _ = review_host.recall_window();
            }),
            measurements: tray::TrayMeasurements::default(),
            routing_intent: Default::default(),
            dispatch: Box::new(move |action| match action {
                MenuAction::Show => {
                    let _ = host.recall_window();
                }
                MenuAction::ManageNodes => (ports.navigate)(TrayMainTarget::Nodes),
                MenuAction::OpenSettings => (ports.navigate)(TrayMainTarget::Settings),
                MenuAction::Quit => {
                    let product = host.clone();
                    drop(host.executor.spawn(async move {
                        match product.exit(ExitKind::Quit).await {
                            Ok(()) => {
                                let _ = slint::quit_event_loop();
                            }
                            Err(error) => {
                                log::warn!("tray quit rejected: {error}");
                                let lang = crate::i18n::runtime_lang(Some(&product.runtime));
                                let title = crate::i18n::t(lang, crate::i18n::key::TRAY_QUIT);
                                let message =
                                    crate::i18n::t(lang, crate::i18n::key::NATIVE_UNKNOWN_ERROR);
                                tray::notify_system_menu(
                                    &product.runtime,
                                    &product.executor,
                                    title,
                                    message,
                                );
                            }
                        }
                    }));
                }
                other => (ports.tray_action)(other),
            }),
        });
        let system_tray = match tray_system::SystemTray::install(&tray) {
            Ok(tray) => Some(tray),
            Err(error) => {
                log::warn!("system tray unavailable: {error}");
                None
            }
        };
        Self {
            system_proxy_live,
            _system_tray: system_tray,
            _tray: tray,
            _install_product: install_product,
            dashboard,
            popup,
        }
    }

    pub(crate) fn tray_available(&self) -> bool {
        self._system_tray
            .as_ref()
            .is_some_and(tray_system::SystemTray::available)
    }

    pub(crate) fn tray_measurement(&self) -> Option<tray::TrayMeasurementRead> {
        self._tray.measurements.read()
    }

    pub(crate) fn clear_tray_measurement(&self) {
        self._tray.measurements.clear();
    }

    pub(crate) fn refresh_system_tray(&self) {
        if let Some(tray) = &self._system_tray {
            tray.refresh();
        }
    }
}
