use std::sync::{Arc, Weak};

use serde_json::Value;

use crate::commands::misc;
use crate::runtime::{
    auto_switch::AutoNodeSwitchedPayload,
    helper::{HelperActionErrorCode, HelperStatusSnapshot},
    proxy::{
        confirmed_helper_gate_decision, exit_ip_refresh_delay_ms,
        install_after_helper_confirmation, runtime_config::api_handoff::ApiRelayEpoch,
        suppress_helper_recovery, ExitSelectionSource, HelperGateDecision, HelperPromptKind,
        ProxyErrorEmitter, ProxyLifecycleEvent, ProxyRuntime,
    },
    AppRuntime,
};

/// The existing proxy observer's notifications, with the native services
/// continuing to own lifecycle, network availability, and detector invalidation.
pub(crate) enum DesktopProxyEvent {
    StartStatusChanged,
    Error {
        generation: u64,
        message: String,
        code: String,
        start_failed: bool,
        start_feedback_owned: bool,
        suppress_helper_recovery: bool,
    },
    SelectionRejected {
        generation: u64,
        source: ExitSelectionSource,
    },
    ResidualSystemProxy(String),
    HelperCoreRegistered,
    HelperActionCompleted {
        success: bool,
        error_code: Option<HelperActionErrorCode>,
    },
    ConfigChanged,
    DashboardEndpointChanged,
    CoexChanged,
}

/// Install after the native runtime services. `publish` only enqueues state
/// or work. `confirm` runs on the startup owner's blocking task and returns
/// affirmative consent only after a real user response on the UI thread.
pub(crate) fn install(
    runtime: &Arc<AppRuntime>,
    executor: &tokio::runtime::Handle,
    publish_ipinfo: misc::NativeIpinfoPublisher,
    publish: impl Fn(DesktopProxyEvent) + Send + Sync + 'static,
    confirm: impl Fn(HelperPromptKind) -> Option<bool> + Send + Sync + 'static,
) -> Result<(), &'static str> {
    if !runtime.proxy().native_service_observer_installed() {
        return Err("native runtime services must be installed before proxy dialogs");
    }
    runtime
        .proxy()
        .install_error_emitter(Box::new(DesktopProxyEmitter {
            runtime: Arc::downgrade(runtime),
            executor: executor.clone(),
            publish_ipinfo,
            publish: Box::new(publish),
            confirm: Box::new(confirm),
        }))
}

struct DesktopProxyEmitter {
    runtime: Weak<AppRuntime>,
    executor: tokio::runtime::Handle,
    publish_ipinfo: misc::NativeIpinfoPublisher,
    publish: Box<dyn Fn(DesktopProxyEvent) + Send + Sync>,
    confirm: Box<dyn Fn(HelperPromptKind) -> Option<bool> + Send + Sync>,
}

impl DesktopProxyEmitter {
    fn publish_error(&self, message: &str, error_code: &str, start_failed: bool) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        (self.publish)(DesktopProxyEvent::Error {
            generation: runtime.proxy().core_generation(),
            message: message.to_owned(),
            code: error_code.to_owned(),
            start_failed,
            start_feedback_owned: ProxyRuntime::start_feedback_owned(),
            suppress_helper_recovery: suppress_helper_recovery(error_code),
        });
    }

    fn install_approved(&self, kind: HelperPromptKind) -> HelperGateDecision {
        let runtime = self.runtime.upgrade();
        let result =
            install_after_helper_confirmation(runtime.as_deref().map(AppRuntime::helper), kind);
        let decision = confirmed_helper_gate_decision(result.as_ref());
        if let Some(result) = result {
            (self.publish)(DesktopProxyEvent::HelperActionCompleted {
                success: result.success,
                error_code: result.error_code,
            });
        }
        decision
    }
}

impl ProxyErrorEmitter for DesktopProxyEmitter {
    fn emit_proxy_error(&self, message: &str, error_code: &str) {
        self.publish_error(message, error_code, false);
    }

    fn emit_proxy_start_status_changed(&self) {
        (self.publish)(DesktopProxyEvent::StartStatusChanged);
    }

    fn emit_proxy_start_failure(&self, message: &str, error_code: &str) {
        self.publish_error(message, error_code, true);
    }

    fn emit_runtime_selection_rejected(&self, generation: u64, source: ExitSelectionSource) {
        (self.publish)(DesktopProxyEvent::SelectionRejected { generation, source });
    }

    fn emit_system_proxy_residual(&self, proxy: &str) {
        (self.publish)(DesktopProxyEvent::ResidualSystemProxy(proxy.to_owned()));
    }

    fn emit_helper_core_registered(&self) {
        (self.publish)(DesktopProxyEvent::HelperCoreRegistered);
    }

    fn emit_auto_node_switched(&self, _: &AutoNodeSwitchedPayload) {
        self.emit_config_changed();
    }

    fn emit_config_changed(&self) {
        (self.publish)(DesktopProxyEvent::ConfigChanged);
    }

    fn schedule_exit_ip_refresh(&self, running: bool) {
        if let Some(runtime) = self.runtime.upgrade() {
            misc::schedule_native_ipinfo_refresh(
                &runtime,
                &self.executor,
                exit_ip_refresh_delay_ms(running),
                self.publish_ipinfo.clone(),
            );
        }
    }

    fn schedule_network_recovery_refresh(&self) {
        if let Some(runtime) = self.runtime.upgrade() {
            misc::schedule_native_network_recovery_refresh(
                &runtime,
                &self.executor,
                self.publish_ipinfo.clone(),
            );
        }
    }

    fn mark_exit_blocked(&self, reason: &str) {
        misc::mark_native_ipinfo_proxy_blocked(&self.publish_ipinfo, reason);
    }

    fn emit_lifecycle(&self, event: &ProxyLifecycleEvent) {
        // Native services deliver lifecycle receipts. The dashboard independently
        // refreshes its capability after the same committed ready transition.
        if event.phase == "ready" {
            self.refresh_dashboard_endpoint(None);
        }
    }

    fn refresh_dashboard_endpoint(&self, _: Option<Arc<ApiRelayEpoch>>) {
        // The dashboard reads the current capability itself, keeping the endpoint credentials private.
        (self.publish)(DesktopProxyEvent::DashboardEndpointChanged);
    }

    fn emit_coex_state(&self, _: Value) {
        (self.publish)(DesktopProxyEvent::CoexChanged);
    }

    fn prompt_helper_gate(&self, status: &HelperStatusSnapshot) -> HelperGateDecision {
        let kind = HelperPromptKind::required(status);
        if (self.confirm)(kind) != Some(true) {
            return HelperGateDecision::Abort;
        }
        self.install_approved(kind)
    }

    fn prompt_helper_upgrade(&self, _: &HelperStatusSnapshot) -> bool {
        let kind = HelperPromptKind::UpgradeOptional;
        if (self.confirm)(kind) != Some(true) {
            return false;
        }
        self.install_approved(kind);
        true
    }

    fn privacy_mode(&self) -> bool {
        crate::commands::config::PRIVACY_MODE.load(std::sync::atomic::Ordering::Relaxed)
    }
}
