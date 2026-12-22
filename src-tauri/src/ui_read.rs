//! Shared UI read contracts. Platform VPN adoption and the window event loop
//! remain responsibilities of the caller; this code never starts a Core.
use serde_json::Value;

#[cfg(target_os = "android")]
pub(crate) mod android_system_start;

use crate::commands::config::{apply_frontend_view, run_startup_maintenance_once};
use crate::response::ApiResponse;
use crate::runtime::{
    config::ConfigManager,
    proxy::{ProxyRuntime, ProxyStatus},
};

/// Retain the known startup maintenance and exactly the existing config view.
pub(crate) fn config_snapshot(config: &ConfigManager) -> ApiResponse<Value> {
    if let Err(error) = run_startup_maintenance_once(config) {
        return ApiResponse::err_with_code(error, "CONFIG_SECURITY_MAINTENANCE_FAILED");
    }
    match config.load_full() {
        Ok(mut cfg) => {
            apply_frontend_view(&mut cfg);
            ApiResponse::ok(cfg)
        }
        Err(error) => ApiResponse::err(format!("{error}")),
    }
}

pub(crate) fn proxy_status_response(proxy: &ProxyRuntime) -> ApiResponse<ProxyStatus> {
    match proxy.status_with_owned_stop_context() {
        Ok(status) => ApiResponse::ok(status),
        Err(error) => ApiResponse::err_with_code(error.to_string(), error.code()),
    }
}

/// Preserve the saved-context and writer-fence behaviour of the original UI.
pub(crate) async fn runtime_snapshot(
    config: &ConfigManager,
    proxy: &ProxyRuntime,
) -> ApiResponse<ProxyStatus> {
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
