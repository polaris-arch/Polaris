//! One native view of the existing updater session. Tokio admits every action
//! and owns terminal deadlines. Slint only projects and presents those receipts.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use polaris_application_ui::window_theme::SavedWindowTheme;
use polaris_slint_desktop_update_window::{BoundPopupView, DisplayFrame, UpdateIntent};
use polaris_updater::popup::action::PopupActionInput;
use polaris_updater::popup::{
    PopupAction, PopupPublication, PopupTransport, PopupWindowPresence, RuntimePopupSession,
    UpdatePopupState,
};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
#[cfg(target_os = "macos")]
use slint::LogicalPosition;
#[cfg(not(target_os = "macos"))]
use slint::PhysicalPosition;
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};

use super::DesktopAppearance;
use crate::runtime::AppRuntime;

thread_local! {
    static MOUNTED: RefCell<Option<Mounted>> = const { RefCell::new(None) };
    static CREATING: Cell<bool> = const { Cell::new(false) };
}

struct Mounted {
    panel: BoundPopupView,
    generation: u64,
    appearance: DesktopAppearance,
    _appearance_monitor: Timer,
}

const PREPARING: u8 = 0;
const ATTACHED: u8 = 1;
const DESTROYED: u8 = 2;

/// Install once using the existing Slint Winit backend selector. Main and
/// regular secondary windows keep the attributes supplied by their host.
pub(crate) fn window_attributes(
    attrs: winit::window::WindowAttributes,
) -> winit::window::WindowAttributes {
    if !CREATING.get() {
        return attrs;
    }
    let attrs = attrs
        .with_active(false)
        .with_resizable(false)
        .with_transparent(false);
    #[cfg(windows)]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs.with_skip_taskbar(true)
    };
    attrs
}

pub(crate) struct PopupHost {
    pub(crate) runtime: Weak<AppRuntime>,
    pub(super) install_product: Weak<crate::slint_host::desktop::Product>,
    pub(crate) executor: tokio::runtime::Handle,
    pub(crate) version: String,
    pub(crate) app_cache_dir: PathBuf,
    pub(crate) open_releases: Arc<dyn Fn(String) -> Result<(), String> + Send + Sync>,
    /// Read the current application appearance on the UI thread.
    pub(super) appearance: Arc<dyn Fn() -> DesktopAppearance + Send + Sync>,
    /// Match the originating shell monitor when it is available.
    pub(crate) monitor: super::PopupMonitorLookup,
    pub(crate) presenting: tokio::sync::Mutex<()>,
}

fn action_error(action: PopupAction, lang: crate::i18n::Lang) -> Option<&'static str> {
    let catalog = crate::slint_host::locale_catalog(lang);
    match action {
        PopupAction::Skip => catalog["mobileSettings"]["update"]["skipFailedPlain"].as_str(),
        PopupAction::ViewLog | PopupAction::ManualDownload => {
            catalog["settings"]["about"]["openExternalFail"].as_str()
        }
        _ => None,
    }
}

impl PopupHost {
    fn dispatch(self: &Arc<Self>, input: PopupActionInput) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let effects = self.clone();
        drop(self.executor.spawn(async move {
            let result = crate::commands::updater::dispatch_popup_input(
                &runtime,
                input,
                effects.version.clone(),
                || Ok(effects.app_cache_dir.clone()),
                |url| (effects.open_releases)(url),
            )
            .await;
            // Rechecks and downloads already publish their own progress and errors.
            if !matches!(
                input.action,
                PopupAction::ViewLog | PopupAction::ManualDownload | PopupAction::Skip
            ) {
                return;
            }
            let failed = !result.is_ok_and(|reply| reply.success);
            let _ = slint::invoke_from_event_loop(move || {
                MOUNTED.with_borrow(|slot| {
                    let Some(mounted) = slot else { return };
                    let current = runtime
                        .updater
                        .read_popup_frame(Some(mounted.generation), |view| {
                            view.action_receipt().request(input.action) == input
                        });
                    if current != Some(true) {
                        return;
                    }
                    let window = mounted.panel.window();
                    let mut model = window.get_model();
                    model.action_error = if failed {
                        action_error(input.action, mounted.appearance.lang)
                            .unwrap_or_default()
                            .into()
                    } else {
                        Default::default()
                    };
                    window.set_model(model);
                });
            });
        }));
    }

    /// Settings and the system tray use the exact same update check and
    /// window owner. A successful receipt distinguishes a displayed update
    /// invitation from a checked channel with no applicable update.
    pub(crate) async fn check_for_update(
        self: &Arc<Self>,
        expected_channel: Option<bool>,
    ) -> Result<crate::tray::TrayUpdateCheckReceipt, crate::tray::TrayUpdateCheckFailure> {
        let runtime = self
            .runtime
            .upgrade()
            .ok_or(crate::tray::TrayUpdateCheckFailure::CheckFailed)?;
        let expected = &runtime.updater;
        crate::tray::check_for_tray_update(
            &runtime,
            self.version.clone(),
            expected_channel,
            move |updater, state| async move {
                if !Arc::ptr_eq(&updater, expected) {
                    return Err("update check and popup owners differ".to_owned());
                }
                self.present(state).await
            },
        )
        .await
    }

    /// Called once for the admitted runtime's existing CheckAppUpdate job.
    pub(crate) fn spawn_startup_check(self: &Arc<Self>) {
        let popup = self.clone();
        drop(self.executor.spawn(async move {
            let Some(runtime) = popup.runtime.upgrade() else {
                return;
            };
            crate::runtime::startup_tasks::run_startup_update(
                &runtime,
                popup.version.clone(),
                |state| popup.present(state),
                |info| {
                    crate::commands::updater::run_app_update_download(&runtime, info, None, || {
                        Ok(popup.app_cache_dir.clone())
                    })
                },
            )
            .await;
        }));
    }

    /// The tray awaits actual presentation, including render or send failure.
    /// Startup can invoke this same path from its existing update task.
    pub(crate) async fn present(self: &Arc<Self>, state: UpdatePopupState) -> Result<(), String> {
        let _presenting = self.presenting.lock().await;
        let runtime = self.runtime.upgrade().ok_or("updater has stopped")?;
        if state.phase == polaris_updater::PopupPhase::Remind
            && runtime
                .config()
                .with_current(crate::commands::updater::app_update_channel_is_prerelease)
                .ok()
                != Some(state.include_prerelease.unwrap_or(false))
        {
            return Err("update channel changed".into());
        }
        let mut presence = None;
        let generation = runtime.updater.present_desktop_popup(state, |state| {
            let transport = Arc::new(Transport {
                host: self.clone(),
                generation: OnceLock::new(),
                presence: Arc::new(AtomicU8::new(PREPARING)),
            });
            let mut session = RuntimePopupSession::new(transport.clone());
            let _ = session.seed(state);
            let _ = transport.generation.set(session.generation());
            presence = Some(Arc::clone(&transport.presence));
            Ok(session)
        })?;
        let created = presence.is_some();
        let (reply, result) = tokio::sync::oneshot::channel();
        let host = self.clone();
        if let Err(error) = slint::winit_030::invoke_from_active_event_loop(move |loop_| {
            let presentation = host
                .render(generation, presence.clone(), Some(loop_))
                .and_then(|()| {
                    if let Some(presence) = presence {
                        presence
                            .compare_exchange(
                                PREPARING,
                                ATTACHED,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            )
                            .map_err(|_| "update popup closed during presentation".to_owned())?;
                    }
                    Ok(())
                });
            let _ = reply.send(presentation);
        }) {
            if created {
                runtime.updater.abandon_failed_popup(generation);
            }
            return Err(error.to_string());
        }
        let receipt = result
            .await
            .unwrap_or_else(|_| Err("update popup event loop stopped".into()));
        if created && receipt.is_err() {
            runtime.updater.abandon_failed_popup(generation);
        }
        receipt
    }

    fn render(
        self: &Arc<Self>,
        generation: u64,
        presence: Option<Arc<AtomicU8>>,
        loop_: Option<&winit::event_loop::ActiveEventLoop>,
    ) -> Result<(), String> {
        let runtime = self.runtime.upgrade().ok_or("updater has stopped")?;
        let appearance = (self.appearance)();
        let follow_system = appearance.theme == SavedWindowTheme::System;
        let frame = runtime
            .updater
            .read_popup_frame(Some(generation), |view| {
                DisplayFrame::project(view, appearance.lang.code(), appearance.dark)
            })
            .ok_or("update popup session was replaced")?;
        MOUNTED.with_borrow_mut(|slot| {
            if let Some(mounted) = slot.as_mut() {
                if mounted.generation == generation {
                    if !mounted.panel.window().window().is_visible() {
                        return Err("the active update popup is hidden".into());
                    }
                    mounted
                        .panel
                        .window()
                        .set_follow_system_theme(follow_system);
                    mounted.panel.apply_frame(frame);
                    mounted.appearance = appearance;
                    return Ok(());
                }
            }
            let Some(presence) = presence else {
                return Err("popup window is unavailable".into());
            };
            if let Some(old) = slot.take() {
                old.panel
                    .window()
                    .hide()
                    .map_err(|error| error.to_string())?;
            }
            let (width, height) = frame.size();
            CREATING.set(true);
            let created = (|| {
                let panel = BoundPopupView::seed_frame(frame).map_err(|error| error.to_string())?;
                panel.window().set_follow_system_theme(follow_system);
                if let Some(monitor) = loop_.and_then(&self.monitor) {
                    #[cfg(target_os = "macos")]
                    let position = monitor
                        .popup_anchor((width, height))
                        .and_then(|anchor| anchor.checked_position())
                        .map(|(x, y)| LogicalPosition::new(x as f32, y as f32));
                    #[cfg(not(target_os = "macos"))]
                    let position = monitor
                        .physical_popup_position((width, height))
                        .map(|(x, y)| PhysicalPosition::new(x, y));
                    if let Some(position) = position {
                        panel.window().window().set_position(position);
                    }
                }
                let host = self.clone();
                panel.on_action(move |input| host.dispatch(input));
                let weak = panel.window().as_weak();
                panel.window().window().on_close_requested(move || {
                    if let Some(panel) = weak.upgrade() {
                        panel.invoke_intent(UpdateIntent::Close);
                    }
                    CloseRequestResponse::KeepWindowShown
                });
                panel
                    .window()
                    .window()
                    .on_winit_window_event(move |_, event| {
                        if matches!(event, winit::event::WindowEvent::Destroyed) {
                            presence.store(DESTROYED, Ordering::Release);
                        }
                        EventResult::Propagate
                    });
                if runtime
                    .updater
                    .read_popup_frame(Some(generation), |_| ())
                    .is_none()
                {
                    return Err("update popup session was replaced before show".to_owned());
                }
                panel.window().show().map_err(|error| error.to_string())?;
                Ok::<_, String>(panel)
            })();
            CREATING.set(false);
            let panel = created?;
            let timer = Timer::default();
            let host = self.clone();
            timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
                let changed = MOUNTED.with_borrow(|slot| {
                    slot.as_ref().is_some_and(|mounted| {
                        mounted.generation == generation
                            && mounted.appearance != (host.appearance)()
                    })
                });
                if changed {
                    let _ = host.render(generation, None, None);
                }
            });
            *slot = Some(Mounted {
                panel,
                generation,
                appearance,
                _appearance_monitor: timer,
            });
            Ok(())
        })
    }
}

struct Transport {
    host: Arc<PopupHost>,
    generation: OnceLock<u64>,
    presence: Arc<AtomicU8>,
}

impl PopupTransport for Transport {
    fn window_presence(&self) -> PopupWindowPresence {
        match self.presence.load(Ordering::Acquire) {
            ATTACHED => PopupWindowPresence::Attached,
            DESTROYED => PopupWindowPresence::Destroyed,
            _ => PopupWindowPresence::Unknown,
        }
    }

    fn send_state(&self, publication: PopupPublication<'_>) -> Result<(), String> {
        let generation = publication.view().generation.get();
        let host = self.host.clone();
        slint::invoke_from_event_loop(move || {
            if let Err(error) = host.render(generation, None, None) {
                log::debug!("update popup frame not displayed: {error}");
            }
        })
        .map_err(|error| error.to_string())
    }

    fn enqueue_close(&self) -> Result<(), String> {
        let generation = *self.generation.get().ok_or("update popup was not bound")?;
        slint::invoke_from_event_loop(move || {
            MOUNTED.with_borrow_mut(|slot| {
                if slot
                    .as_ref()
                    .is_some_and(|mounted| mounted.generation == generation)
                {
                    if let Some(mounted) = slot.take() {
                        if let Err(error) = mounted.panel.window().hide() {
                            log::warn!("could not hide update popup: {error}");
                        }
                    }
                }
            });
        })
        .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_action_failures_are_localized_without_replacing_download_errors() {
        for lang in crate::i18n::SUPPORTED {
            let link = action_error(PopupAction::ViewLog, lang).unwrap();
            let skip = action_error(PopupAction::Skip, lang).unwrap();
            assert!(!link.is_empty() && !skip.is_empty());
            assert_ne!(link, skip);
            assert_eq!(action_error(PopupAction::ManualDownload, lang), Some(link));
            assert_eq!(action_error(PopupAction::Update, lang), None);
            assert_eq!(action_error(PopupAction::Retry, lang), None);
        }
    }
}
