//! The OS instance guard outlives the runtime and all its windows. A secondary
//! launch can only enqueue a wake; it cannot open a profile or construct a host.
use super::AppRuntime;
use crate::{
    app_tray::MenuAction,
    commands::{config::project_unlocked_ui_view, vpn::VpnChallengeKey},
    desktop_instance::{self, DesktopAdmission, RecallInbox},
    desktop_profile_transfer, desktop_runtime_init,
    exit_lifecycle::{self, DesktopExitReady, ExitCleanupState, ExitKind},
    slint_desktop::{
        projection::{spawn_home_projection, RuntimeAttachment, RuntimeStatus},
        SlintDesktopHost,
    },
    slint_extras::{DesktopExtraPorts, DesktopExtras},
};
use polaris_application_ui::HomeApplicationState;
use polaris_slint_desktop_surface::{
    window::{WindowIngress, WindowPlacement, WindowWake},
    ApplicationPage, Dashboard,
};
use polaris_system_integration::tray_overlay::TrayMainTarget;
use slint::{
    platform::WindowEvent, winit_030::WinitWindowAccessor, CloseRequestResponse, ComponentHandle,
    Timer, TimerMode,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
    Arc, Mutex,
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};
use tokio::runtime::{Handle, Runtime};

pub(crate) mod graphics;
mod restart;
#[cfg(target_os = "macos")]
pub(super) mod titlebar;
use restart::RestartLaunch;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub(super) mod frame;

type LaunchResult = Result<(), Box<dyn std::error::Error>>;
pub(crate) type MainWindowSlot = Arc<Mutex<slint::Weak<Dashboard>>>;

thread_local! {
    static WINDOWS: RefCell<Weak<DesktopWindows>> = const { RefCell::new(Weak::new()) };
}

fn on_main_windows(run: impl FnOnce(&Rc<DesktopWindows>)) {
    let windows = WINDOWS.with(|slot| slot.borrow().upgrade());
    if let Some(windows) = windows {
        run(&windows);
    }
}

pub(super) fn refresh_system_tray() {
    on_main_windows(|windows| windows.extras.refresh_system_tray());
}

pub(super) fn reveal_helper_recovery() {
    on_main_windows(|windows| windows.reveal(Some(TrayMainTarget::HelperRecovery)));
}

pub(super) fn reveal_for_consent() -> Option<Dashboard> {
    let windows = WINDOWS.with(|slot| slot.borrow().upgrade())?;
    windows.reveal(None);
    if windows.product.cleanup.is_committed() {
        return None;
    }
    let mounted = windows.mounted.borrow();
    Some(mounted.as_ref()?.ui.clone_strong())
}

fn has_active_editor(ui: &Dashboard) -> bool {
    ui.get_node_editor_model().open
        || ui.get_mesh_editor_open()
        || ui.get_subscription_editor_open()
        || ui.get_routing_rule_draft().open
        || ui.get_routing_entity_draft().open
        || !ui.get_routing_picker().ticket.is_empty()
        || ui.get_network_settings_open()
        || ui.get_backup_settings_open()
        || ui.get_pending_model().open
}

#[derive(Clone)]
struct Recall {
    inbox: Arc<RecallInbox>,
    wake: WindowWake,
    posted: Arc<AtomicBool>,
    page: Arc<Mutex<Option<TrayMainTarget>>>,
}

impl Recall {
    fn offer(&self) -> bool {
        self.offer_page(None)
    }

    fn offer_page(&self, page: Option<TrayMainTarget>) -> bool {
        if !self.inbox.offer() {
            return false;
        }
        if let Some(page) = page {
            *self.page.lock().unwrap_or_else(|error| error.into_inner()) = Some(page);
        }
        // This post targets the process. It can restore a Dashboard even
        // after the previous window, renderer and read lease have dropped.
        if !self.posted.swap(true, Ordering::AcqRel) {
            let posted = self.posted.clone();
            let page = self.page.clone();
            if slint::invoke_from_event_loop(move || {
                posted.store(false, Ordering::Release);
                let page = page
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
                on_main_windows(|windows| windows.reveal(page));
            })
            .is_err()
            {
                // Startup replays the inbox even if no window is mounted.
                self.posted.store(false, Ordering::Release);
            }
        }
        true
    }

    fn stop(&self) {
        self.inbox.stop();
        self.wake.close();
    }
}

#[derive(Clone)]
pub(crate) struct Product {
    pub(crate) runtime: Arc<AppRuntime>,
    pub(crate) cleanup: Arc<ExitCleanupState>,
    pub(crate) executor: Handle,
    pub(crate) graphics: graphics::GraphicsStartup,
    recall: Recall,
    restart: Arc<Mutex<Option<RestartLaunch>>>,
    pub(crate) geometry_writes: Arc<super::desktop_settings::WindowWrites>,
    pub(super) previous_profile: Option<desktop_profile_transfer::StartupProfileNotice>,
    pub(crate) uninstall: super::desktop_settings::UninstallView,
    pub(crate) helper_settings: super::desktop_settings::HelperView,
}

impl Product {
    pub(crate) fn recall_window(&self) -> bool {
        !self.cleanup.is_committed() && self.recall.offer()
    }

    pub(crate) fn focus_vpn_auth(&self, key: VpnChallengeKey) -> bool {
        let allowed = project_unlocked_ui_view(|| Ok::<_, ()>(Some(key.is_current(&self.runtime))))
            .ok()
            .flatten()
            .unwrap_or(false);
        if self.cleanup.is_committed() || !allowed {
            return false;
        }
        let mut accepted = false;
        on_main_windows(|windows| {
            if windows.mount(false).is_ok() {
                accepted = windows
                    .mounted
                    .borrow()
                    .as_ref()
                    .is_some_and(|mounted| mounted._binding.focus_vpn_auth(&mounted.ui, &key));
                if accepted {
                    windows.reveal(None);
                }
            }
        });
        accepted
    }

    pub(crate) fn focus_tailscale(&self, id: &str, generation: u64) -> bool {
        let allowed = project_unlocked_ui_view(|| {
            Ok::<_, ()>(Some(
                self.runtime.proxy().core_generation() == generation
                    && self.runtime.proxy().management_target_for(id).is_some(),
            ))
        })
        .ok()
        .flatten()
        .unwrap_or(false);
        if self.cleanup.is_committed() || !allowed {
            return false;
        }
        let mut accepted = false;
        on_main_windows(|windows| {
            if windows.mount(false).is_ok() {
                accepted = windows.mounted.borrow().as_ref().is_some_and(|mounted| {
                    mounted
                        ._binding
                        .focus_tailscale(&mounted.ui, id, generation)
                });
                if accepted {
                    windows.reveal(None);
                }
            }
        });
        accepted
    }

    pub(crate) fn focus_taildrop(&self, id: &str, generation: u64, peer: Option<&str>) -> bool {
        let allowed = project_unlocked_ui_view(|| {
            Ok::<_, ()>(Some(self.runtime.proxy().core_generation() == generation))
        })
        .ok()
        .flatten()
        .unwrap_or(false);
        if self.cleanup.is_committed() || !allowed {
            return false;
        }
        let mut accepted = false;
        on_main_windows(|windows| {
            if windows.mount(false).is_ok() {
                accepted = windows.mounted.borrow().as_ref().is_some_and(|mounted| {
                    mounted
                        ._binding
                        .focus_taildrop(&mounted.ui, id, generation, peer)
                });
                if accepted {
                    windows.reveal(None);
                }
            }
        });
        accepted
    }

    /// OS callbacks supply their own acknowledgement after the commit. Only
    /// the primary loop releases the process lease, including on restart.
    pub(crate) async fn exit(&self, kind: ExitKind) -> Result<(), String> {
        if self.cleanup.wait_for_commit().await {
            return Ok(());
        }
        let result = if matches!(kind, ExitKind::Quit) {
            exit_lifecycle::request_desktop_runtime_quit(
                &self.runtime,
                &self.cleanup,
                || self.recall.stop(),
                || {},
            )
            .await
        } else {
            self.prepare_exit()
                .await
                .and_then(|ready| self.commit_prepared_exit(ready, kind))
        };
        if result.is_err() && self.cleanup.wait_for_commit().await {
            return Ok(());
        }
        result
    }

    pub(crate) async fn prepare_exit(&self) -> Result<DesktopExitReady, String> {
        exit_lifecycle::prepare_desktop_runtime_exit(&self.runtime, &self.cleanup).await
    }

    pub(crate) async fn restart(&self) -> Result<(), String> {
        let launch = RestartLaunch::current().map_err(|error| error.to_string())?;
        let ready = self.prepare_exit().await?;
        exit_lifecycle::commit_desktop_runtime_exit(
            &self.runtime,
            ready,
            ExitKind::Restart,
            || self.recall.stop(),
            || {
                *self
                    .restart
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(launch)
            },
        )?;
        slint::quit_event_loop().map_err(|error| error.to_string())
    }

    pub(crate) fn commit_prepared_exit(
        &self,
        ready: DesktopExitReady,
        kind: ExitKind,
    ) -> Result<(), String> {
        exit_lifecycle::commit_desktop_runtime_exit(
            &self.runtime,
            ready,
            kind,
            || self.recall.stop(),
            || {},
        )
    }

    fn request_close(
        &self,
        has_tray: bool,
        window: slint::Weak<Dashboard>,
    ) -> CloseRequestResponse {
        use crate::startup::{resolve_close_action, CloseAction};

        let minimize_to_tray = has_tray
            && self
                .runtime
                .config()
                .with_current(|config| {
                    config
                        .get("minimizeToTray")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(true)
                })
                .unwrap_or(false);
        match resolve_close_action(self.cleanup.is_committed(), has_tray, minimize_to_tray) {
            CloseAction::AllowClose => return CloseRequestResponse::HideWindow,
            CloseAction::EnterLightweight => {
                queue_lightweight(window);
                return CloseRequestResponse::KeepWindowShown;
            }
            CloseAction::QuitApp => {}
        }
        self.queue_quit(window);
        CloseRequestResponse::KeepWindowShown
    }

    pub(super) fn queue_quit(&self, window: slint::Weak<Dashboard>) {
        let owner = self.clone();
        self.executor.spawn(async move {
            match owner.exit(ExitKind::Quit).await {
                Ok(()) => {
                    let _ = slint::quit_event_loop();
                }
                Err(message) => {
                    let _ = window
                        .upgrade_in_event_loop(move |ui| ui.set_action_feedback(message.into()));
                }
            }
        });
    }
}

pub(crate) fn run(arg_hidden: bool) -> LaunchResult {
    let executor = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (request, inbox) = RecallInbox::new();
    let recall = Recall {
        inbox: Arc::new(request),
        wake: WindowWake::default(),
        posted: Arc::default(),
        page: Arc::default(),
    };
    let caller = recall.clone();
    let DesktopAdmission::Primary(instance) =
        desktop_instance::admit(&executor, move || caller.offer())?
    else {
        return Ok(());
    };
    let restart = Arc::new(Mutex::new(None));
    let result = primary(&executor, recall, inbox, arg_hidden, restart.clone());
    instance.release(&executor);
    result?;
    drop(executor);
    let launch = restart
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    if let Some(launch) = launch {
        launch.start()?;
    }
    Ok(())
}

/// Admission failed before the runtime or main window existed. Return the
/// original error so the normal startup path releases the instance and exits.
fn report_transfer_error(error: std::io::Error) -> std::io::Error {
    use crate::i18n::{key, runtime_lang, t};
    use desktop_profile_transfer::startup_block::StartupProfileBlock;
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};

    let block = StartupProfileBlock::installed(error.kind());
    let lang = runtime_lang(None);
    let quit = t(lang, key::TRAY_QUIT);
    let show = t(lang, key::NATIVE_SHOW_PREVIOUS);
    let buttons = if block.can_open_previous() {
        MessageButtons::OkCancelCustom(show.clone(), quit)
    } else {
        MessageButtons::OkCustom(quit)
    };
    let choice = MessageDialog::new()
        .set_title("Polaris")
        .set_level(MessageLevel::Error)
        .set_description(t(lang, block.message_key()))
        .set_buttons(buttons)
        .show();
    block.finish(
        choice == MessageDialogResult::Ok || choice == MessageDialogResult::Custom(show),
        |dir| {
            let _ = open::that_detached(dir);
        },
        || error,
    )
}

fn report_interface_start_failure(_executor: &Runtime, runtime: Option<&AppRuntime>) {
    use crate::i18n::{key, runtime_lang, t};

    let message = t(runtime_lang(runtime), key::NATIVE_INTERFACE_FAILED);
    #[cfg(target_os = "linux")]
    {
        use crate::slint_extras::tray::send_linux_notification_async;

        // The tray may already have stopped the thread that owns GTK's default
        // context. A synchronous GTK dialog can no longer dispatch there.
        match _executor.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                send_linux_notification_async("Polaris", &message),
            )
            .await
        }) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => log::warn!("Could not report desktop startup failure: {error}"),
            Err(error) => log::warn!("Desktop startup failure notification timed out: {error}"),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        use rfd::{MessageDialog, MessageLevel};

        let _ = MessageDialog::new()
            .set_title("Polaris")
            .set_level(MessageLevel::Error)
            .set_description(message)
            .show();
    }
}

fn primary(
    executor: &Runtime,
    recall: Recall,
    inbox: Receiver<()>,
    arg_hidden: bool,
    restart: Arc<Mutex<Option<RestartLaunch>>>,
) -> LaunchResult {
    // The admitted process clears old AppKit preferences before its first
    // native dialog or window can resolve a language.
    #[cfg(target_os = "macos")]
    let migrated_language =
        crate::app_language::clear_legacy_override(desktop_instance::PRODUCT_ID);
    let workspace = desktop_profile_transfer::prepare_installed().map_err(report_transfer_error)?;
    let previous_profile = workspace.notice();
    let permit = desktop_runtime_init::claim()?;
    super::prepare_profile(workspace.root())?;
    #[cfg(target_os = "macos")]
    if migrated_language {
        log::info!("Cleared the legacy Polaris native language override");
    }
    let raw = super::read_config_raw(workspace.root());
    let graphics = graphics::GraphicsStartup::from_profile(raw.as_deref());
    let silent = arg_hidden || crate::startup::config_silent_start(raw.as_deref());
    #[cfg(target_os = "macos")]
    let backend = i_slint_backend_winit::Backend::builder()
        .with_renderer_name(graphics.renderer_name())
        .with_window_attributes_hook(titlebar::window_attributes)
        // Slint's default menu would replace the process menu on window activation.
        .with_default_menu_bar(false)
        .build()
        .and_then(|backend| {
            slint::platform::set_platform(Box::new(backend))
                .map_err(slint::PlatformError::SetPlatformError)
        });
    #[cfg(not(target_os = "macos"))]
    let backend = {
        let selector = slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name(graphics.renderer_name().into())
            .with_winit_window_attributes_hook(crate::slint_extras::window_attributes);
        #[cfg(target_os = "linux")]
        let selector = selector.with_winit_custom_application_handler(
            crate::slint_extras::LinuxWindowEvents {
                software: !graphics.preferences.hardware_acceleration,
            },
        );
        selector.select()
    };
    backend.inspect_err(|_| {
        if !silent {
            report_interface_start_failure(executor, None);
        }
    })?;
    let _entered = executor.enter();
    let (runtime, cleanup) = permit
        .start_product(workspace, executor.handle())?
        .into_parts();
    let window_path = runtime
        .config()
        .dir()
        .join(crate::desktop_profile_transfer::WINDOW_STATE_FILENAME);
    let product = Product {
        runtime: Arc::new(runtime),
        cleanup: Arc::new(cleanup),
        executor: executor.handle().clone(),
        graphics,
        recall,
        restart,
        geometry_writes: Arc::new(super::desktop_settings::WindowWrites::new(window_path)),
        previous_profile,
        uninstall: Default::default(),
        helper_settings: Default::default(),
    };
    executor.block_on(product.runtime.proxy.recover_system_proxy_on_startup());
    let result = mount(&product, inbox, silent);
    executor.block_on(product.geometry_writes.finish());
    // A native loop can terminate without a close request (external quit,
    // initialization failure). All paths converge on the same exit owner.
    let cleanup = if product.cleanup.is_finished() {
        Ok(())
    } else {
        executor.block_on(product.exit(ExitKind::Final))
    };
    if result.is_err() && !silent {
        report_interface_start_failure(executor, Some(&product.runtime));
    }
    cleanup?;
    result
}

const LIGHTWEIGHT_TICK: Duration = Duration::from_secs(30);
const LIGHTWEIGHT_RECLAIM_SECS: u64 = 10 * 60;
const LIGHTWEIGHT_TICKS: u8 = (LIGHTWEIGHT_RECLAIM_SECS / LIGHTWEIGHT_TICK.as_secs()) as u8;

#[derive(Clone, Copy, Default)]
struct LightweightDelay(u8);

impl LightweightDelay {
    fn advance(&mut self, eligible: bool) -> bool {
        self.0 = if eligible {
            self.0.saturating_add(1)
        } else {
            0
        };
        self.0 >= LIGHTWEIGHT_TICKS
    }
}

#[derive(Default)]
struct LightweightRelease(Cell<Option<Arc<()>>>);

impl LightweightRelease {
    fn queue(&self) -> std::sync::Weak<()> {
        let owner = Arc::new(());
        let queued = Arc::downgrade(&owner);
        self.0.set(Some(owner));
        queued
    }

    fn cancel(&self) {
        self.0.set(None);
    }
}

struct MountedWindow {
    material: graphics::MainWindowMaterial,
    _placement: WindowPlacement<RuntimeAttachment>,
    _binding: super::view::ApplicationBinding,
    geometry: Rc<super::desktop_settings::WindowGeometry>,
    force_hide: Rc<Cell<bool>>,
    lightweight_release: LightweightRelease,
    ui: Dashboard,
}

struct DesktopWindows {
    product: Product,
    host: SlintDesktopHost,
    extras: Rc<DesktopExtras>,
    services: super::services::Services,
    state: Arc<Mutex<HomeApplicationState>>,
    ingress: WindowIngress,
    target: MainWindowSlot,
    mounted: RefCell<Option<MountedWindow>>,
    idle: Timer,
    delay: Cell<LightweightDelay>,
    #[cfg(target_os = "macos")]
    requested: Cell<bool>,
}

impl DesktopWindows {
    fn mount(self: &Rc<Self>, show: bool) -> LaunchResult {
        if self.mounted.borrow().is_some() {
            return Ok(());
        }
        crate::logging::memory::invalidate();
        #[cfg(target_os = "macos")]
        let ui = titlebar::dashboard()?;
        #[cfg(not(target_os = "macos"))]
        let ui = Dashboard::new()?;
        let product = &self.product;
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        frame::bind(&ui);
        product.graphics.configure_window(&ui);
        let material = graphics::MainWindowMaterial::default();
        let geometry = super::desktop_settings::WindowGeometry::new(
            &ui,
            &product.runtime,
            product.geometry_writes.clone(),
        );
        let binding = super::bind_desktop(
            &ui,
            product,
            &self.host,
            self.extras.clone(),
            self.services.clone(),
            geometry.clone(),
        )?;
        let closing = product.clone();
        let extras = Rc::downgrade(&self.extras);
        let weak = ui.as_weak();
        let force_hide = Rc::new(Cell::new(false));
        let hiding = force_hide.clone();
        let placement = WindowPlacement::bind(
            &ui,
            RuntimeStatus {
                host: self.host.clone(),
                executor: product.executor.clone(),
            },
            self.state.clone(),
            &self.ingress,
            move || {
                if hiding.get() {
                    CloseRequestResponse::HideWindow
                } else {
                    let has_tray = extras
                        .upgrade()
                        .is_some_and(|extras| extras.tray_available());
                    closing.request_close(has_tray, weak.clone())
                }
            },
        )?;
        if show {
            ui.show()?;
            material.presented(&ui, false);
        }
        *self
            .target
            .lock()
            .map_err(|_| "desktop window slot is unavailable")? = ui.as_weak();
        self.mounted.replace(Some(MountedWindow {
            material,
            _placement: placement,
            _binding: binding,
            geometry,
            force_hide,
            lightweight_release: LightweightRelease::default(),
            ui,
        }));
        self.delay.set(LightweightDelay::default());
        let windows = Rc::downgrade(self);
        self.idle
            .start(TimerMode::Repeated, LIGHTWEIGHT_TICK, move || {
                if let Some(windows) = windows.upgrade() {
                    windows.on_idle_tick();
                }
            });
        Ok(())
    }

    fn reveal(self: &Rc<Self>, page: Option<TrayMainTarget>) {
        if self.product.cleanup.is_committed() {
            return;
        }
        if let Err(error) = self.mount(false) {
            log::error!("desktop main window could not be restored: {error}");
            super::notifications::notify_window_unavailable(
                &self.product.runtime,
                &self.product.executor,
            );
            return;
        }
        // The posted wake may arrive after the next idle tick. Start a new
        // hidden interval so that tick cannot reclaim the window first.
        self.delay.set(LightweightDelay::default());
        let window = self.mounted.borrow().as_ref().map(|mounted| {
            // A reveal can reach the same window before its queued close runs.
            mounted.lightweight_release.cancel();
            (mounted.ui.as_weak(), mounted.material.clone())
        });
        if let Some(ui) = window.as_ref().and_then(|(window, _)| window.upgrade()) {
            // Direct in-process routes also need an inbox item before WindowPlacement
            // can restore a hidden or minimized window. External recall may already
            // have left that item in the bounded inbox.
            if (!ui.window().is_visible() || ui.window().is_minimized())
                && !self.product.recall.inbox.offer()
            {
                return;
            }
            if !ui.window().has_winit_window() {
                ui.set_native_material_active(false);
            }
            // An automatic error can request attention without dismissing the
            // currently edited draft or changing the page behind it.
            if let Some(target) = page.filter(|target| {
                *target != TrayMainTarget::HelperRecovery || !has_active_editor(&ui)
            }) {
                match target {
                    TrayMainTarget::Nodes => ui.invoke_open_tray_page(ApplicationPage::Nodes),
                    TrayMainTarget::Settings => ui.invoke_open_tray_page(ApplicationPage::Settings),
                    TrayMainTarget::HelperRecovery => ui.invoke_open_helper_settings(),
                }
            }
        }
        #[cfg(target_os = "macos")]
        self.requested.set(true);
        #[cfg(target_os = "macos")]
        crate::desktop_instance::set_dock_visible(true);
        #[cfg(target_os = "macos")]
        if let Some(main) = objc2::MainThreadMarker::new() {
            let app = objc2_app_kit::NSApplication::sharedApplication(main);
            if app.isHidden() {
                app.unhide(None);
            }
        }
        self.product.recall.wake.request();
        if let Some((window, material)) = window {
            let _ = window.upgrade_in_event_loop(move |ui| material.presented(&ui, true));
        }
    }

    fn on_idle_tick(&self) {
        let enabled = self
            .product
            .runtime
            .config()
            .with_current(|config| config["autoLightweightMode"].as_bool() == Some(true))
            .unwrap_or(false);
        let hidden = self.mounted.borrow().as_ref().is_some_and(|mounted| {
            let window = mounted.ui.window();
            !window.is_visible() || window.is_minimized()
        });
        let mut delay = self.delay.get();
        let ready = delay.advance(enabled && hidden && self.extras.tray_available());
        self.delay.set(delay);
        if ready {
            self.release_main(true);
        }
    }

    fn release_main(&self, lightweight: bool) {
        if lightweight && (!self.extras.tray_available() || self.product.cleanup.is_committed()) {
            return;
        }
        let mounted = self.mounted.borrow_mut().take();
        let Some(mounted) = mounted else {
            return;
        };
        self.idle.stop();
        self.delay.set(LightweightDelay::default());
        let mut slot = self
            .target
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *slot = slint::Weak::default();
        drop(slot);
        mounted.geometry.flush();
        // Reuse the normal visibility transition to relinquish the shared
        // history only if no other visible Dashboard consumes it.
        if lightweight && mounted.ui.window().is_visible() {
            mounted.force_hide.set(true);
            mounted
                .ui
                .window()
                .dispatch_event(WindowEvent::CloseRequested);
        }
        drop(mounted);
        if lightweight {
            // A retained tray session outlives its editor. Retire only the
            // discarded window's save watches, not the ongoing login.
            self.product
                .runtime
                .mesh()
                .retire_main_window_tailscale_drafts();
            // The tray can outlive the window indefinitely. Return unused heap pages once,
            // after dropping the dashboard and its models, without touching live allocations.
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            // SAFETY: malloc_trim takes a padding size only and synchronizes glibc arenas.
            unsafe {
                nix::libc::malloc_trim(0);
            }
            // The view timer was dropped with the window. Reusing the idle timer
            // cancels this sample automatically if the main window is remounted.
            if crate::logging::session_diagnostic_enabled() {
                let executor = self.product.executor.clone();
                let renderer = self.product.graphics.renderer_name();
                self.idle
                    .start(TimerMode::SingleShot, Duration::from_secs(5), move || {
                        if crate::logging::session_diagnostic_enabled() {
                            crate::logging::memory::record(
                                &executor,
                                format!("trigger_page=lightweight requested_renderer={renderer}"),
                            );
                        }
                    });
            }
        }
        #[cfg(target_os = "macos")]
        if lightweight {
            self.requested.set(false);
            crate::desktop_instance::set_dock_visible(false);
        }
    }

    fn release_presented(&self, shown: Dashboard) {
        let still_current = self
            .mounted
            .borrow()
            .as_ref()
            .is_some_and(|mounted| std::ptr::eq(mounted.ui.window(), shown.window()));
        // The queued handle must not keep the dashboard alive through release_main.
        drop(shown);
        if still_current {
            self.release_main(true);
        }
    }
}

fn queue_lightweight(window: slint::Weak<Dashboard>) {
    on_main_windows(|windows| {
        let Some(release) = windows
            .mounted
            .borrow()
            .as_ref()
            .map(|mounted| mounted.lightweight_release.queue())
        else {
            return;
        };
        if let Err(error) = slint::invoke_from_event_loop(move || {
            if let Some(shown) = release.upgrade().and_then(|_| window.upgrade()) {
                on_main_windows(|windows| windows.release_presented(shown));
            }
        }) {
            log::warn!("could not queue lightweight mode: {error}");
        }
    });
}

fn mount(product: &Product, inbox: Receiver<()>, silent: bool) -> LaunchResult {
    super::initialize(&product.runtime, &product.executor)?;
    let host = SlintDesktopHost::installed(product.runtime.clone());
    let _session = desktop_instance::install_session(product)?;
    let target = MainWindowSlot::default();
    if silent {
        // The tray can be the first consumer, before the usual window binding.
        let _ = crate::commands::config::read_runtime_privacy_mode(product.runtime.config());
        #[cfg(target_os = "macos")]
        graphics::sync_motion();
    }
    let extras = Rc::new(install_extras(product, target.clone())?);
    let show = !silent || !extras.tray_available();
    let (notifications, services, ip_info) = super::notifications::Notifications::attach(
        &product.runtime,
        &product.executor,
        target.clone(),
        product.helper_settings.clone(),
    )?;
    let state = Arc::new(Mutex::new(HomeApplicationState::default()));
    extras.dashboard.bind_traffic_state(state.clone());
    let early_recall = inbox.try_recv().is_ok();
    let recall_owner = product.runtime.clone();
    let recall_executor = product.executor.clone();
    let ingress =
        WindowIngress::new(inbox, product.recall.wake.clone()).with_recall_failure(move || {
            super::notifications::notify_window_unavailable(&recall_owner, &recall_executor);
        });
    let windows = Rc::new(DesktopWindows {
        product: product.clone(),
        host: host.clone(),
        extras: extras.clone(),
        services,
        state: state.clone(),
        ingress,
        target,
        mounted: RefCell::new(None),
        idle: Timer::default(),
        delay: Cell::default(),
        #[cfg(target_os = "macos")]
        requested: Cell::new(show),
    });
    WINDOWS.with(|slot| *slot.borrow_mut() = Rc::downgrade(&windows));
    if show {
        windows.mount(true)?;
    }
    if early_recall {
        // The IPC acknowledgement can precede the Slint event-loop proxy.
        windows.reveal(None);
    }
    #[cfg(target_os = "macos")]
    if !show {
        let _ = slint::invoke_from_event_loop(|| {
            on_main_windows(|windows| {
                if !windows.requested.get() {
                    crate::desktop_instance::set_dock_visible(false);
                }
            });
        });
    }
    product.recall.wake.request();
    let running = Arc::new(AtomicBool::new(true));
    let observer = spawn_home_projection(&product.executor, host, state, running.clone());
    crate::runtime::startup_tasks::start_native(
        &product.runtime,
        &product.executor,
        || extras.popup.spawn_startup_check(),
        |delay| {
            crate::commands::misc::schedule_native_ipinfo_refresh(
                &product.runtime,
                &product.executor,
                delay,
                ip_info,
            )
        },
        move |notice| notifications.registration(notice),
    );
    let result = slint::run_event_loop_until_quit();
    product.recall.stop();
    WINDOWS.with(|slot| *slot.borrow_mut() = Weak::new());
    windows.release_main(false);
    running.store(false, Ordering::Release);
    observer.abort();
    let _ = product.executor.block_on(observer);
    result.map_err(Into::into)
}

fn install_extras(product: &Product, target: MainWindowSlot) -> Result<DesktopExtras, String> {
    let cache = dirs::cache_dir()
        .ok_or("no platform cache directory")?
        .join(desktop_instance::PRODUCT_ID);
    let owner = product.clone();
    let locking = product.clone();
    let manual_target = target.clone();
    let ports = DesktopExtraPorts::new(
        product,
        target,
        cache,
        |url| open::that_detached(url).map_err(|error| error.to_string()),
        move |target| {
            if owner.cleanup.is_committed() {
                return;
            }
            owner.recall.offer_page(Some(target));
        },
        move |action| match action {
            MenuAction::EnterLightweight => {
                if let Some(window) = manual_target.lock().ok().map(|slot| slot.clone()) {
                    queue_lightweight(window);
                }
            }
            MenuAction::Lock => {
                let lang = crate::i18n::runtime_lang(Some(&locking.runtime));
                if let Err(message) = crate::slint_extras::tray::lock_now(&locking.runtime, lang) {
                    crate::slint_extras::tray::notify_system_menu(
                        &locking.runtime,
                        &locking.executor,
                        crate::i18n::t(lang, crate::i18n::key::TRAY_LOCK_NOW),
                        message.into(),
                    );
                }
            }
            _ => log::warn!("unhandled native menu request"),
        },
    );
    Ok(DesktopExtras::install(product, ports))
}

#[cfg(test)]
mod tests;
