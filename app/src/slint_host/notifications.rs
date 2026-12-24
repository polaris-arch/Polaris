//! The window only receives presentation events. Runtime and scheduler
//! callbacks outlive window visibility, so keep weak handles at this boundary.
mod system;

use super::{
    desktop::{self, MainWindowSlot},
    desktop_proxy::{self, DesktopProxyEvent},
    desktop_settings::HelperView,
    services::{ServiceEvent, Services},
    words,
};
use crate::{
    commands::{config::project_unlocked_ui_view, misc::NativeIpinfoPublisher},
    i18n,
    runtime::{
        helper::StartupHelperCoreNotice,
        proxy::{code, ExitSelectionSource, HelperPromptKind},
        AppRuntime,
    },
    slint_extras::dashboard::DashboardHost,
};
use slint::ComponentHandle;
use std::sync::{mpsc, Arc, Weak};

#[derive(Clone)]
pub(super) struct Notifications {
    window: MainWindowSlot,
    owner: Weak<AppRuntime>,
    executor: tokio::runtime::Handle,
    helper_settings: HelperView,
    recall: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Notifications {
    pub(super) fn attach(
        owner: &Arc<AppRuntime>,
        executor: &tokio::runtime::Handle,
        window: MainWindowSlot,
        helper_settings: HelperView,
        recall: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<(Self, Services, NativeIpinfoPublisher), &'static str> {
        let target = Self {
            window,
            owner: Arc::downgrade(owner),
            executor: executor.clone(),
            helper_settings,
            recall: Arc::new(recall),
        };
        let updates = target.clone();
        let services = Services::start(owner, executor, move |event| updates.service(event))?;
        let ip_info = services.ipinfo_publisher();
        let events = target.clone();
        let consent = target.clone();
        let changed = services.clone();
        desktop_proxy::install(
            owner,
            executor,
            ip_info.clone(),
            move |event| events.proxy(event, &changed),
            move |prompt| consent.confirm(prompt),
        )?;
        Ok((target, services, ip_info))
    }

    fn message(
        &self,
        generation: Option<u64>,
        content: impl FnOnce(i18n::Lang) -> String + Send + 'static,
    ) {
        self.message_if(
            false,
            move |owner| {
                generation.is_none_or(|expected| owner.proxy().core_generation() == expected)
            },
            content,
        );
    }

    fn message_if(
        &self,
        visible_only: bool,
        current: impl FnOnce(&AppRuntime) -> bool + Send + 'static,
        content: impl FnOnce(i18n::Lang) -> String + Send + 'static,
    ) {
        let receiver = self.owner.clone();
        let Some(window) = self.window.lock().ok().map(|slot| slot.clone()) else {
            return;
        };
        let _ = window.upgrade_in_event_loop(move |ui| {
            let Some(owner) = receiver.upgrade() else {
                return;
            };
            if !ui.get_privacy_covered()
                && (!visible_only || ui.window().is_visible() && !ui.window().is_minimized())
                && current(&owner)
            {
                ui.set_action_feedback(content(i18n::runtime_lang(Some(&owner))).into());
            }
        });
    }

    fn service(&self, event: ServiceEvent) {
        match event {
            ServiceEvent::NetworkAvailability {
                generation,
                available,
            } => {
                self.message(Some(generation), move |lang| {
                    words(
                        lang,
                        "home",
                        if available {
                            "networkRestored"
                        } else {
                            "networkDisconnected"
                        },
                    )
                    .into()
                });
            }
            ServiceEvent::Lifecycle(event) => {
                if event.terminal {
                    let _ = slint::invoke_from_event_loop(desktop::refresh_system_tray);
                }
                if event.phase == "stopped" {
                    DashboardHost::endpoint_changed();
                }
                if event.terminal {
                    if let Some(message) = event.message.filter(|s| !s.is_empty()) {
                        self.message(Some(event.main_generation), move |_| message);
                    }
                }
            }
            ServiceEvent::SubscriptionUpdated(result)
                if result["success"].as_bool() == Some(false) =>
            {
                let detail = serde_json::json!({
                    "errorKind": result["errorKind"].as_str(),
                    "httpStatus": result["httpStatus"].as_u64(),
                });
                self.message_if(
                    true,
                    |_| true,
                    move |lang| {
                        format!(
                            "{}\n{}",
                            words(lang, "nodes", "subAutoUpdateFail"),
                            super::subscriptions::failure_detail(lang, &detail)
                        )
                    },
                );
            }
            // Configuration, scheduler progress, activity and detection are
            // read together with the current runtime publication on refresh.
            _ => {}
        }
    }

    pub(super) fn registration(&self, notice: StartupHelperCoreNotice) {
        self.helper_settings.core_changed();
        if let StartupHelperCoreNotice::LegacyUpgradeable = notice {
            self.message(None, |lang| words(lang, "helper", "upgradeDescCard").into());
        }
    }

    fn proxy(&self, event: DesktopProxyEvent, services: &Services) {
        match event {
            DesktopProxyEvent::StartStatusChanged => {
                let _ = slint::invoke_from_event_loop(desktop::refresh_system_tray);
            }
            DesktopProxyEvent::ConfigChanged => {
                services.on_config_changed();
                let _ = slint::invoke_from_event_loop(desktop::refresh_system_tray);
            }
            DesktopProxyEvent::Error {
                generation,
                message,
                code,
                start_failed,
                start_feedback_owned,
                suppress_helper_recovery,
            } => {
                if let Some((owner, notice)) = self.owner.upgrade().zip(system::proxy_notice(
                    &code,
                    start_failed,
                    start_feedback_owned,
                )) {
                    let proxy = Arc::downgrade(&owner.proxy);
                    system::post_notice(&owner, &self.executor, notice, move || {
                        proxy
                            .upgrade()
                            .is_some_and(|proxy| proxy.core_generation() == generation)
                    });
                }
                self.proxy_error(
                    generation,
                    message,
                    helper_recovery_allowed(&code, suppress_helper_recovery),
                );
            }
            DesktopProxyEvent::ResidualSystemProxy(proxy) => {
                if let Some(owner) = self.owner.upgrade() {
                    self.message(Some(owner.proxy().core_generation()), move |lang| {
                        words(lang, "proxy", "systemProxyResidualDesc").replace("{{proxy}}", &proxy)
                    });
                }
            }
            DesktopProxyEvent::DashboardEndpointChanged => DashboardHost::endpoint_changed(),
            DesktopProxyEvent::CoexChanged => {
                let window = self.window.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = window.lock().ok().and_then(|slot| slot.upgrade()) {
                        ui.invoke_coex_report_changed();
                    }
                });
            }
            DesktopProxyEvent::SelectionRejected { generation, source } => {
                if source == ExitSelectionSource::Renderer {
                    services.record_renderer_selection_rejection(generation);
                }
                self.selection_rejected(generation, source);
            }
            DesktopProxyEvent::HelperActionCompleted {
                success,
                error_code,
            } => {
                self.helper_settings.core_changed();
                if !success {
                    self.message(None, move |lang| {
                        HelperView::action_feedback(lang, error_code).into()
                    });
                }
            }
            DesktopProxyEvent::HelperCoreRegistered => self.helper_settings.core_changed(),
        }
    }

    fn proxy_error(&self, generation: u64, message: String, recover_helper: bool) {
        let receiver = self.owner.clone();
        let foreground = self.window.lock().ok().map(|slot| slot.clone());
        let recalled = recover_helper.then(|| self.window.clone());
        let _ = slint::invoke_from_event_loop(move || {
            let Some(owner) = receiver.upgrade() else {
                return;
            };
            desktop::refresh_system_tray();
            let can_present = || {
                project_unlocked_ui_view(|| {
                    Ok::<_, ()>((owner.proxy().core_generation() == generation).then_some(()))
                })
                .ok()
                .flatten()
                .is_some()
            };
            if !can_present() {
                return;
            }
            let ui = if let Some(recalled) = recalled {
                desktop::reveal_helper_recovery();
                recalled.lock().ok().and_then(|slot| slot.upgrade())
            } else {
                foreground.and_then(|window| window.upgrade())
            };
            let Some(ui) = ui else {
                return;
            };
            if !ui.get_privacy_covered() && can_present() {
                ui.set_action_feedback(message.into());
            }
        });
    }

    fn selection_rejected(&self, intent: u64, source: ExitSelectionSource) {
        match source {
            ExitSelectionSource::NativeMenu { action_key } => {
                if let Some(owner) = self.owner.upgrade() {
                    let proxy = Arc::downgrade(&owner.proxy);
                    system::post(&owner, &self.executor, move |lang| {
                        proxy
                            .upgrade()
                            .filter(|proxy| proxy.selector_intent_is_current(intent))?;
                        Some((
                            i18n::t(lang, action_key),
                            i18n::t(lang, i18n::key::NATIVE_SWITCH_REJECTED),
                        ))
                    });
                }
            }
            ExitSelectionSource::Renderer => self.message_if(
                false,
                move |owner| owner.proxy().selector_intent_is_current(intent),
                |lang| words(lang, "home", "switchError").into(),
            ),
            ExitSelectionSource::TrayOverlay { presentation_id } => {
                if let Err(error) = crate::slint_extras::tray::present_selection_rejection(
                    self.owner.clone(),
                    presentation_id,
                    intent,
                ) {
                    log::debug!("could not enqueue tray selection feedback: {error}");
                }
            }
        }
    }

    // Called only from the existing blocking installation gate. The main
    // thread owns the dialog, and only the affirmative button may proceed.
    fn confirm(&self, prompt: HelperPromptKind) -> Option<bool> {
        let owner = self.owner.upgrade()?;
        let text = prompt.text(i18n::runtime_lang(Some(&owner)));
        if !(self.recall)() {
            return None;
        }
        let (answer, receive) = mpsc::channel();
        let window = self.window.clone();
        slint::invoke_from_event_loop(move || {
            let Some(ui) = window.lock().ok().and_then(|slot| slot.upgrade()) else {
                return;
            };
            if ui.get_privacy_covered() {
                return;
            }
            let choice = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Warning)
                .set_title(text.title)
                .set_description(text.body)
                .set_buttons(rfd::MessageButtons::OkCancelCustom(
                    text.confirm.clone(),
                    text.cancel,
                ))
                .show();
            let _ = answer.send(
                choice == rfd::MessageDialogResult::Ok
                    || choice == rfd::MessageDialogResult::Custom(text.confirm),
            );
        })
        .ok()?;
        receive.recv().ok()
    }
}

fn helper_recovery_allowed(code: &str, suppressed: bool) -> bool {
    !suppressed
        && matches!(
            code,
            code::HELPER_CORE_ABSENT | code::HELPER_CORE_INVALID | code::HELPER_CORE_MISMATCH
        )
}

pub(super) fn notify_window_unavailable(runtime: &AppRuntime, executor: &tokio::runtime::Handle) {
    system::post(runtime, executor, |lang| {
        Some((
            "Polaris".into(),
            i18n::t(lang, i18n::key::NATIVE_INTERFACE_FAILED),
        ))
    });
}

/// The mesh attempt owner calls this once after a successful browser handoff.
pub(crate) fn notify_tailscale_login(runtime: &AppRuntime, executor: &tokio::runtime::Handle) {
    system::post_notice(
        runtime,
        executor,
        system::Notice::category("tsLogin"),
        || true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_actionable_helper_core_failures_reveal_settings() {
        for error_code in [
            code::HELPER_CORE_ABSENT,
            code::HELPER_CORE_INVALID,
            code::HELPER_CORE_MISMATCH,
        ] {
            assert!(helper_recovery_allowed(error_code, false));
            assert!(!helper_recovery_allowed(error_code, true));
        }
        for error_code in [
            code::HELPER_GATE_ABORTED,
            code::HELPER_NOT_INSTALLED,
            code::CORE_BUNDLE_MISMATCH,
        ] {
            assert!(!helper_recovery_allowed(error_code, false));
        }
    }
}
