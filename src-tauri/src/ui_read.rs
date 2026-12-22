//! Shared UI read contracts. Platform VPN adoption and the window event loop
//! remain responsibilities of the caller; this code never starts a Core.

mod system_proxy;

use polaris_unlock::{detector::unix_millis, UnlockSnapshot};
use serde_json::Value;

#[cfg(desktop)]
pub(crate) mod desktop_core;

#[cfg(all(desktop, feature = "slint-desktop-host"))]
pub(crate) mod pending;

#[cfg(target_os = "android")]
pub(crate) mod android_system_start;

use crate::commands::config::{apply_frontend_view, run_startup_maintenance_once};
use crate::response::ApiResponse;
use crate::runtime::{
    proxy::{PendingChangesSummary, ProxyRuntime, ProxyStatus},
    AppRuntime,
};

/// UI queries borrow one already-published application runtime. They cannot
/// supply config and proxy from different profiles or create a second owner.
/// This keeps existing query preparation, not a new privilege boundary:
/// configuration runs startup maintenance and status may refresh observations.
pub(crate) struct UiReadDispatch<'a> {
    owner: &'a AppRuntime,
}

impl<'a> UiReadDispatch<'a> {
    pub(crate) fn from_owner(owner: &'a AppRuntime) -> Self {
        Self { owner }
    }

    /// First-window preference only. System theme comes from the UIKit scene
    /// once it exists; this read never asks another renderer or window.
    #[cfg(target_os = "ios")]
    pub(crate) fn ios_startup_window_theme(&self) -> crate::window_theme::SavedWindowTheme {
        use crate::window_theme::SavedWindowTheme;
        self.owner
            .config()
            .with_current(crate::window_theme::ios_startup_window_theme)
            .unwrap_or(SavedWindowTheme::System)
    }

    /// Retain the known startup maintenance and exactly the existing config view.
    pub(crate) fn config_snapshot(&self) -> ApiResponse<Value> {
        let config = self.owner.config();
        if let Err(error) = run_startup_maintenance_once(config) {
            return ApiResponse::err_with_code(error, "CONFIG_SECURITY_MAINTENANCE_FAILED");
        }
        match self.with_loaded_config(|mut cfg| {
            apply_frontend_view(&mut cfg);
            cfg
        }) {
            Ok(cfg) => ApiResponse::ok(cfg),
            Err(error) => ApiResponse::err(format!("{error}")),
        }
    }

    /// Read one validated publication from this owner. The canonical store may
    /// initialize a missing document or persist a migration under its writer.
    /// Legacy repair is a separate admission step, not a projection effect.
    pub(crate) fn with_loaded_config<T>(
        &self,
        project: impl FnOnce(Value) -> T,
    ) -> Result<T, polaris_store::StoreError> {
        self.owner.config().load_full().map(project)
    }

    /// Existing network-detection hydration only. The unlock owner controls
    /// outlet invalidation and TTL; this read never runs a detector or
    /// refreshes Core status. The consumer still owns event/response ordering.
    pub(crate) fn network_detection_snapshot(&self) -> Option<UnlockSnapshot> {
        if !self.owner.proxy().status().running {
            return None;
        }
        self.owner.unlock().peek(unix_millis())
    }

    /// Existing product pending-details query, including the revert preview.
    /// The native banner uses the narrower projection in `pending` instead.
    pub(crate) fn pending_summary(&self) -> ApiResponse<PendingChangesSummary> {
        ApiResponse::ok(self.owner.proxy().pending_changes())
    }

    /// Preserve the saved-context and writer-fence behaviour of the original UI.
    pub(crate) async fn runtime_snapshot(&self) -> ApiResponse<ProxyStatus> {
        let config = self.owner.config();
        let proxy = self.owner.proxy();
        proxy.refresh_native_auto_observation().await;
        let _ = config.with_current(|_| ());
        let mut response = proxy_status_response(proxy);
        for _ in 0..50 {
            if response.code.as_deref() != Some("PROXY_STATUS_WRITER_BUSY") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            response = proxy_status_response(proxy);
        }
        response
    }
}

pub(crate) fn proxy_status_response(proxy: &ProxyRuntime) -> ApiResponse<ProxyStatus> {
    match proxy.status_with_owned_stop_context() {
        Ok(status) => ApiResponse::ok(status),
        Err(error) => ApiResponse::err_with_code(error.to_string(), error.code()),
    }
}
