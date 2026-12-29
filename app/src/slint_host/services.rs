use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};

use polaris_unlock::{UnlockResult, UnlockSnapshot};
use serde_json::Value;
use tokio::{runtime::Handle, sync::mpsc};

use crate::commands::{
    manual_network::{
        cancel_manual_network_check, manual_network_check_native, ManualCheckFailure,
        ManualCheckResponse,
    },
    subscription::SubscriptionEvents,
    unlock::run_runtime_unlock_cycle,
};
use crate::runtime::{
    measurement_scheduler::MeasurementSchedulerOwner,
    proxy::{MeshLoginFallbackEvent, NativeServiceEvent, ProxyLifecycleEvent},
    rule_resource_scheduler::RuleResourceSchedulerOwner,
    subscription_refresh::SubscriptionRefreshToken,
    subscription_scheduler::{SubscriptionSchedulerOwner, SubscriptionSchedulerTask},
    unlock::{UnlockEventPublisher, UnlockEventSink},
    AppRuntime,
};

pub(super) enum ServiceEvent {
    #[cfg(mobile)]
    ProxyError(String),
    ConfigChanged,
    Lifecycle(ProxyLifecycleEvent),
    NetworkProfileMatchChanged,
    BuiltinRuleDamageChanged,
    #[cfg(desktop)]
    NetworkAvailability {
        generation: u64,
        available: bool,
    },
    IpInfoUpdated,
    SubscriptionProgress,
    #[cfg(desktop)]
    SubscriptionUpdated(Value),
    Unlock,
}

#[cfg(mobile)]
pub(crate) const MOBILE_TAILSCALE_LOGIN_NOTICE: (i32, &str) = (7, "tsLogin");

#[cfg(mobile)]
pub(crate) fn mobile_proxy_notice(code: &str) -> Option<(i32, &'static str)> {
    use crate::runtime::proxy::code;
    Some(match code {
        code::PROCESS_EXITED | code::AUTO_RESTART_FAILED => (1, "proxyError"),
        code::SYSTEM_PROXY_FAILED | code::EXIT_MISMATCH => (2, "proxyMisdirected"),
        code::RULE_RESOURCES_MISSING => (3, "ruleResourcesMissing"),
        code::OUTBOUND_INTERFACE_UNAVAILABLE => (4, "outboundInterfaceUnavailable"),
        code::TUN_ROUTE_NOT_CAPTURED => (5, "tunRouteNotCaptured"),
        code::TUN_ADAPTER_MISSING => (6, "tunAdapterMissing"),
        _ => return None,
    })
}

#[cfg(mobile)]
pub(crate) fn mobile_notification_preference(runtime: &AppRuntime) -> Option<bool> {
    runtime
        .config()
        .with_current(|saved| saved["desktopNotifications"].as_bool().unwrap_or(true))
        .ok()
}

#[derive(Clone)]
enum SubscriptionActivity {
    Progress(Value, SubscriptionRefreshToken),
    Finished {
        generation: u64,
        failure: Option<Value>,
    },
}

impl SubscriptionActivity {
    fn generation(&self) -> u64 {
        match self {
            Self::Progress(_, token) => token.generation(),
            Self::Finished { generation, .. } => *generation,
        }
    }
}

#[derive(Clone)]
enum ExitFeedback {
    Login(MeshLoginFallbackEvent),
    SavedApplyRejected(crate::runtime::proxy::runtime_config::StagedSaveOwner),
    #[cfg(mobile)]
    Selection {
        generation: u64,
        intent: u64,
        pending_name: Option<String>,
    },
    Switch {
        generation: u64,
        intent: u64,
        key: &'static str,
        name: String,
    },
}

#[derive(Clone)]
pub(crate) struct Services {
    events: NativeEvents,
    subscription: Option<SubscriptionSchedulerTask>,
    scene_match_revision: Arc<AtomicU64>,
    exit_feedback: Arc<Mutex<Option<(ExitFeedback, Instant)>>>,
    renderer_selection_rejection: Arc<AtomicU64>,
}

impl Services {
    #[cfg(mobile)]
    pub(crate) fn start_mobile(
        runtime: &Arc<AppRuntime>,
        executor: &Handle,
    ) -> Result<Self, &'static str> {
        Self::start(runtime, executor, |event| {
            // Native windows can be replaced. Resolve the live Activity only at
            // delivery time. UIKit refreshes its scene from the published view.
            match event {
                #[cfg(target_os = "android")]
                ServiceEvent::ProxyError(code) => crate::android_ui::notify_proxy_error(&code),
                #[cfg(target_os = "ios")]
                ServiceEvent::ProxyError(code) => crate::slint_ios::notify_proxy_error(&code),
                ServiceEvent::Lifecycle(receipt)
                    if receipt.terminal && receipt.error_code.is_some() =>
                {
                    log::warn!("Mobile proxy lifecycle failed: {:?}", receipt.error_code);
                }
                _ => {}
            }
            #[cfg(target_os = "android")]
            crate::android_ui::signal_host();
        })
    }

    #[cfg(mobile)]
    pub(crate) fn start_mobile_jobs(
        &self,
        runtime: &Arc<AppRuntime>,
        #[cfg(target_os = "ios")] foreground: tokio::sync::watch::Receiver<bool>,
    ) {
        let publish = self.ipinfo_publisher();
        crate::runtime::startup_tasks::start_native_mobile(
            runtime,
            &self.events.executor,
            move |runtime, executor, delay| {
                crate::commands::misc::schedule_native_ipinfo_refresh(
                    runtime, executor, delay, publish,
                )
            },
            #[cfg(target_os = "ios")]
            foreground,
            #[cfg(target_os = "android")]
            || crate::android_ui::document_cache_dir().map_err(|e| e.to_string()),
        );
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn start_observed_ios_probes(
        &self,
        runtime: &Arc<AppRuntime>,
        proof: Arc<crate::runtime::proxy::ColdIosMeasurement>,
    ) {
        let events = self.events.clone();
        crate::commands::misc::schedule_native_observed_ios_ipinfo(
            runtime,
            &self.events.executor,
            proof.clone(),
            move || events.publish(ServiceEvent::IpInfoUpdated),
        );
        crate::commands::unlock::spawn_observed_ios_unlock(
            runtime,
            &self.events.executor,
            self.events.unlock.clone(),
            proof,
        );
    }

    pub(super) fn ipinfo_publisher(&self) -> crate::commands::misc::NativeIpinfoPublisher {
        use crate::commands::misc::NativeIpinfoEvent;
        let services = self.clone();
        Arc::new(move |event| match event {
            NativeIpinfoEvent::ExitRecovered => services.invalidate_unlock(true, false),
            NativeIpinfoEvent::SnapshotUpdated => {
                services.events.publish(ServiceEvent::IpInfoUpdated)
            }
        })
    }

    pub(super) fn start(
        runtime: &Arc<AppRuntime>,
        executor: &Handle,
        mut publish: impl FnMut(ServiceEvent) + Send + 'static,
    ) -> Result<Self, &'static str> {
        runtime.proxy().install_native_service_observer(|| {
            let (sender, mut receiver) = mpsc::unbounded_channel();
            executor.spawn(async move {
                while let Some(event) = receiver.recv().await {
                    publish(event);
                }
            });
            let unlock = runtime.unlock().event_publisher(executor, {
                let sender = sender.clone();
                move || {
                    let _ = sender.send(ServiceEvent::Unlock);
                }
            });
            let events = NativeEvents {
                runtime: Arc::downgrade(runtime),
                executor: executor.clone(),
                sender,
                unlock,
                subscription_activity: Arc::default(),
            };
            let subscription = SubscriptionSchedulerOwner::start_native(
                runtime,
                executor,
                Arc::new(events.clone()),
            );
            MeasurementSchedulerOwner::start_native(runtime, executor);
            RuleResourceSchedulerOwner::start_native(runtime, executor, {
                let events = events.clone();
                move || events.config_changed()
            });
            let services = Self {
                events,
                subscription,
                scene_match_revision: Arc::default(),
                exit_feedback: Arc::default(),
                renderer_selection_rejection: Arc::default(),
            };
            let receiver = services.clone();
            (services, move |event| receiver.observe(event))
        })
    }

    fn observe(&self, event: NativeServiceEvent) {
        match event {
            NativeServiceEvent::MeshLoginFallback(frame) => {
                if let Ok(mut notice) = self.exit_feedback.lock() {
                    *notice = (frame.engaged || frame.server_name.is_some())
                        .then_some((ExitFeedback::Login(frame), Instant::now()));
                }
            }
            NativeServiceEvent::AutoNodeSwitched {
                generation,
                intent,
                outcome,
            } => {
                use crate::runtime::auto_select::{Cause, Leg};
                let key = match (outcome.leg, outcome.cause) {
                    (Leg::Failover, Cause::Failover) => "failover",
                    (Leg::Select, Cause::Failover) | (Leg::Failover, _) => "unknown",
                    (Leg::Select, cause) => cause.as_str(),
                };
                if let Ok(mut notice) = self.exit_feedback.lock() {
                    let frame = ExitFeedback::Switch {
                        generation,
                        intent,
                        key,
                        name: outcome.new_server_name,
                    };
                    *notice = Some((frame, Instant::now()));
                }
            }
            NativeServiceEvent::SavedApplyRejected(owner) => {
                if let Ok(mut notice) = self.exit_feedback.lock() {
                    *notice = Some((ExitFeedback::SavedApplyRejected(owner), Instant::now()));
                }
            }
            NativeServiceEvent::BuiltinRuleDamageChanged => {
                self.events.publish(ServiceEvent::BuiltinRuleDamageChanged);
            }
            NativeServiceEvent::NetworkProfileMatchChanged => {
                self.scene_match_revision.fetch_add(1, Ordering::Release);
                self.events
                    .publish(ServiceEvent::NetworkProfileMatchChanged);
            }
            #[cfg(mobile)]
            NativeServiceEvent::ConfigChanged => self.on_config_changed(),
            #[cfg(mobile)]
            NativeServiceEvent::RefreshExit(running) => {
                if let Some(runtime) = self.events.runtime.upgrade() {
                    crate::commands::misc::schedule_native_ipinfo_refresh(
                        &runtime,
                        &self.events.executor,
                        crate::runtime::proxy::exit_ip_refresh_delay_ms(running),
                        self.ipinfo_publisher(),
                    );
                }
            }
            #[cfg(mobile)]
            NativeServiceEvent::ExitBlocked(reason) => {
                crate::commands::misc::mark_native_ipinfo_proxy_blocked(
                    &self.ipinfo_publisher(),
                    &reason,
                );
            }
            #[cfg(mobile)]
            NativeServiceEvent::SelectionRejected { generation, intent } => {
                self.record_renderer_selection_rejection(intent);
                self.mobile_selection_feedback(generation, intent, None);
            }
            #[cfg(mobile)]
            NativeServiceEvent::ProxyError(code) => {
                self.events.publish(ServiceEvent::ProxyError(code))
            }
            NativeServiceEvent::Lifecycle(event) => {
                if self.is_current_generation(event.main_generation) {
                    match event.phase {
                        "ready" => self.on_core_ready(),
                        "stopped" => self.on_core_stopped(),
                        _ => {}
                    }
                }
                self.events.publish(ServiceEvent::Lifecycle(event));
            }
            #[cfg(desktop)]
            NativeServiceEvent::NetworkAvailability {
                generation,
                available,
            } => {
                if self.is_current_generation(generation) {
                    self.on_network_changed(available);
                    self.events.publish(ServiceEvent::NetworkAvailability {
                        generation,
                        available,
                    });
                }
            }
            NativeServiceEvent::UnlockInvalidation {
                running,
                exit_blocked,
            } => {
                self.invalidate_unlock(running, exit_blocked);
            }
        }
    }

    pub(super) fn scene_match_revision(&self) -> u64 {
        self.scene_match_revision.load(Ordering::Acquire)
    }

    pub(super) fn record_renderer_selection_rejection(&self, intent: u64) {
        // The reconciliation event can reach the UI before the pending receipt.
        self.renderer_selection_rejection
            .fetch_max(intent, Ordering::AcqRel);
    }

    #[cfg(desktop)]
    pub(super) fn accepts_renderer_pending(&self, runtime: &AppRuntime, intent: u64) -> bool {
        runtime.proxy().selector_intent_is_current(intent)
            && self.renderer_selection_rejection.load(Ordering::Acquire) < intent
    }

    #[cfg(mobile)]
    pub(super) fn mobile_selection_feedback(
        &self,
        generation: u64,
        intent: u64,
        pending_name: Option<String>,
    ) {
        let Ok(mut slot) = self.exit_feedback.lock() else {
            return;
        };
        if pending_name.is_some()
            && self.renderer_selection_rejection.load(Ordering::Acquire) >= intent
        {
            return;
        }
        let frame = ExitFeedback::Selection {
            generation,
            intent,
            pending_name,
        };
        *slot = Some((frame, Instant::now()));
    }

    pub(super) fn exit_feedback(
        &self,
        runtime: &AppRuntime,
        lang: crate::i18n::Lang,
    ) -> Option<String> {
        // Match the existing one-off feedback duration without another timer.
        let frame = {
            let mut stored = self.exit_feedback.lock().ok()?;
            let (frame, shown_since) = stored.as_ref()?;
            if shown_since.elapsed() >= Duration::from_millis(2200) {
                *stored = None;
                return None;
            }
            frame.clone()
        };
        let proxy = runtime.proxy();
        let frame = match frame {
            ExitFeedback::Switch {
                generation,
                intent,
                key,
                name,
            } => {
                if !proxy.selector_operation_is_current(generation, intent) {
                    return None;
                }
                return super::locale_catalog(lang)["autoSelect"]["event"][key]
                    .as_str()
                    .map(|pattern| pattern.replace("{{name}}", &name));
            }
            #[cfg(mobile)]
            ExitFeedback::Selection {
                generation,
                intent,
                pending_name,
            } => {
                use crate::commands::server::ServerSwitchStatus;
                if !proxy.selector_operation_is_current(generation, intent) {
                    return None;
                }
                let (status, name) = match pending_name {
                    Some(name) => (ServerSwitchStatus::Pending, name),
                    None => (ServerSwitchStatus::Rejected, String::new()),
                };
                return super::view::node_selection_feedback(lang, status, &name);
            }
            ExitFeedback::SavedApplyRejected(owner) => {
                return owner
                    .is_current(proxy)
                    .then(|| super::words(lang, "home", "pendingSavedApplyRejected").to_owned());
            }
            ExitFeedback::Login(frame) => frame,
        };
        if !proxy.selector_operation_is_current(frame.generation, frame.intent)
            || proxy.login_fallback_engaged() != frame.engaged
        {
            return None;
        }
        let word = |key| super::words(lang, "nodes", key);
        if frame.engaged {
            Some(word("meshLoginFallbackTitle").into())
        } else {
            frame
                .server_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .map(|name| word("meshLoginFallbackRestored").replace("{{name}}", name))
        }
    }

    fn is_current_generation(&self, generation: u64) -> bool {
        self.events
            .runtime
            .upgrade()
            .is_some_and(|runtime| runtime.proxy().core_generation() == generation)
    }

    fn on_core_ready(&self) {
        self.events.wake_measurement_for_config_or_core();
        if let Some(subscription) = &self.subscription {
            subscription.proxy_or_network_ready();
        }
    }

    fn on_core_stopped(&self) {
        self.events.wake_measurement_for_config_or_core();
    }

    #[cfg(desktop)]
    fn on_network_changed(&self, available: bool) {
        if let Some(runtime) = self.events.runtime.upgrade() {
            runtime.measurement_scheduler.network_changed();
        }
        if available {
            if let Some(subscription) = &self.subscription {
                subscription.proxy_or_network_ready();
            }
        }
    }

    pub(super) fn subscription_events(&self) -> Arc<dyn SubscriptionEvents> {
        Arc::new(self.events.clone())
    }

    pub(super) fn subscription_progress(&self, id: &str) -> Option<Value> {
        let state = self
            .events
            .subscription_activity
            .lock()
            .ok()?
            .get(id)?
            .clone();
        match state {
            SubscriptionActivity::Progress(frame, token) => token.is_current().then_some(frame),
            SubscriptionActivity::Finished { failure, .. } => failure,
        }
    }

    pub(super) fn subscription_generation(&self, id: &str) -> Option<u64> {
        self.events
            .subscription_activity
            .lock()
            .ok()?
            .get(id)
            .map(SubscriptionActivity::generation)
    }

    pub(super) fn subscription_failures(&self) -> HashMap<String, Value> {
        let Ok(activity) = self.events.subscription_activity.lock() else {
            return HashMap::new();
        };
        activity
            .iter()
            .filter_map(|(id, state)| match state {
                SubscriptionActivity::Finished {
                    failure: Some(frame),
                    ..
                } => Some((id.clone(), frame.clone())),
                _ => None,
            })
            .collect()
    }

    pub(super) fn retain_subscription_activity(&self, exists: impl Fn(&str) -> bool) {
        if let Ok(mut activity) = self.events.subscription_activity.lock() {
            activity.retain(|id, _| exists(id));
        }
    }

    pub(super) fn on_config_changed(&self) {
        self.events.config_changed();
    }

    pub(super) async fn manual_network_check(
        &self,
        request_id: String,
        force: bool,
        allow_start: bool,
    ) -> Result<ManualCheckResponse, ManualCheckFailure> {
        let runtime = self
            .events
            .runtime
            .upgrade()
            .ok_or_else(|| ManualCheckFailure::new("readyUnknown"))?;
        manual_network_check_native(
            &runtime,
            request_id,
            force,
            allow_start,
            &self.events.executor,
            self.events.unlock.clone(),
            &|_| self.events.publish(ServiceEvent::IpInfoUpdated),
        )
        .await
    }

    pub(super) fn cancel_manual_network_check(&self, request_id: &str) {
        cancel_manual_network_check(request_id);
    }

    pub(super) fn invalidate_unlock(&self, running: bool, exit_blocked: bool) {
        if let Some(runtime) = self.events.runtime.upgrade() {
            runtime
                .unlock()
                .invalidate(&self.events, running, exit_blocked);
        }
    }
}

#[derive(Clone)]
struct NativeEvents {
    runtime: Weak<AppRuntime>,
    executor: Handle,
    sender: mpsc::UnboundedSender<ServiceEvent>,
    unlock: UnlockEventPublisher,
    subscription_activity: Arc<Mutex<HashMap<String, SubscriptionActivity>>>,
}

impl NativeEvents {
    fn wake_measurement_for_config_or_core(&self) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.measurement_scheduler.config_or_core_changed();
        }
    }

    fn publish(&self, event: ServiceEvent) {
        // The refresh and unlock owners may hold their publication fences.
        let _ = self.sender.send(event);
    }
}

impl SubscriptionEvents for NativeEvents {
    fn progress(&self, mut frame: Value, token: &SubscriptionRefreshToken) {
        if let Some(fields) = frame.as_object_mut() {
            fields.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "phase" | "done" | "total" | "errorKind" | "code" | "httpStatus"
                )
            });
        }
        if let Ok(mut activity) = self.subscription_activity.lock() {
            let id = token.subscription_id();
            match frame["phase"].as_str() {
                Some("fetching" | "providers" | "reconciling") => {
                    activity.insert(
                        id.to_owned(),
                        SubscriptionActivity::Progress(frame, token.clone()),
                    );
                }
                Some("failed" | "done" | "unchanged") => {
                    // A scheduled refresh may finish before the view consumes
                    // the previous manual receipt for this subscription.
                    activity.insert(
                        id.to_owned(),
                        SubscriptionActivity::Finished {
                            generation: token.generation(),
                            failure: (frame["phase"] == "failed").then_some(frame),
                        },
                    );
                }
                _ => {}
            }
        }
        self.publish(ServiceEvent::SubscriptionProgress);
    }

    #[cfg(desktop)]
    fn automatic_update(&self, frame: Value) {
        self.publish(ServiceEvent::SubscriptionUpdated(frame));
    }

    #[cfg(mobile)]
    fn automatic_update(&self, _: Value) {
        self.publish(ServiceEvent::SubscriptionProgress);
    }

    fn config_changed(&self) {
        self.wake_measurement_for_config_or_core();
        self.publish(ServiceEvent::ConfigChanged);
    }

    fn invalidate_unlock(&self, runtime: &AppRuntime, running: bool) {
        runtime.unlock().invalidate(self, running, false);
    }
}

impl UnlockEventSink for NativeEvents {
    fn progress(&self, service_id: &str, result: &UnlockResult) {
        self.unlock.progress(service_id, result);
    }

    fn updated(&self, snapshot: &UnlockSnapshot) {
        self.unlock.updated(snapshot);
    }

    fn invalidated(&self, running: bool, exit_blocked: bool) {
        self.unlock.invalidated(running, exit_blocked);
    }

    fn schedule_self_run(&self, token: u64) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let sink = self.clone();
        runtime
            .unlock
            .schedule_self_run_with(&self.executor, token, move || async move {
                let runtime = sink.runtime.upgrade()?;
                Some(run_runtime_unlock_cycle(&runtime, sink, false).await)
            });
    }
}

#[cfg(test)]
mod tests {
    use super::{mpsc, Arc, Handle, NativeEvents, SubscriptionEvents, Weak};
    use crate::runtime::{
        subscription_refresh::SubscriptionRefreshAdmission, unlock::UnlockRuntime,
    };
    use serde_json::json;

    #[tokio::test]
    async fn a_new_refresh_supersedes_an_unread_receipt_only_for_the_same_subscription() {
        let executor = Handle::current();
        let unlock = UnlockRuntime::default();
        let events = NativeEvents {
            runtime: Weak::new(),
            executor: executor.clone(),
            sender: mpsc::unbounded_channel().0,
            unlock: unlock.event_publisher(&executor, || {}),
            subscription_activity: Arc::default(),
        };
        let admission = SubscriptionRefreshAdmission::default();
        let first = admission.try_admit("a").unwrap();
        let generation = first.token().generation();
        events.progress(json!({"phase":"failed"}), &first.token());
        drop(first);
        let other = admission.try_admit("b").unwrap();
        events.progress(json!({"phase":"fetching"}), &other.token());
        let superseded =
            || events.subscription_activity.lock().unwrap()["a"].generation() > generation;
        assert!(!superseded());
        let second = admission.try_admit("a").unwrap();
        events.progress(json!({"phase":"fetching"}), &second.token());
        assert!(superseded());
        events.progress(json!({"phase":"unchanged"}), &second.token());
        drop(second);
        assert!(superseded());
    }
}
