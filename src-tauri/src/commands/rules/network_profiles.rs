//! Saved scene status and explicit user access to Android Wi-Fi permission.

use tauri::State;

use crate::response::ApiResponse;
use crate::runtime::AppRuntime;
use polaris_config_engine::builder::network_env::{BuiltinDhcpStatus, ResolvedProbe};

/// Read the saved scenes and the matching observations from the running Core.
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub async fn network_profile_resolved_sources(
    state: State<'_, AppRuntime>,
) -> Result<ApiResponse<Vec<ResolvedProbe>>, ()> {
    let list = {
        let cfg = match state.config().load_full() {
            Ok(c) => c,
            Err(e) => return Ok(ApiResponse::err(format!("{e}"))),
        };
        match state.proxy().network_profile_resolved_sources(&cfg) {
            Ok(list) => list,
            Err(e) => return Ok(ApiResponse::err(e)),
        }
    };
    #[cfg(target_os = "android")]
    let list = {
        let mut list = list;
        if list.iter().any(|source| source.available) {
            let permission = crate::runtime::proxy::android_bridge::wifi_scene_permission()
                .await
                .ok();
            for source in &mut list {
                source.set_wifi_permission(permission);
            }
        }
        list
    };
    Ok(ApiResponse::ok(list))
}

/// 内置解析器「当前网络 DHCP 下发的 DNS」（`builtin-netenv-dhcp`，D5）在本机是否可用。
///
/// 不可用时引用它的 DNS 规则整条不生成（生成侧 B，同一判据），UI 据此在 DNS 动作选择处提示。
#[allow(
    clippy::needless_pass_by_value,
    reason = "Tauri IPC command owns its deserialized payload across the call"
)]
#[tauri::command]
pub fn network_profile_builtin_dhcp_status(
    state: State<'_, AppRuntime>,
) -> ApiResponse<BuiltinDhcpStatus> {
    let cfg = match state.config().load_full() {
        Ok(c) => c,
        Err(e) => return ApiResponse::err(format!("{e}")),
    };
    match state.proxy().network_profile_builtin_dhcp_status(&cfg) {
        Ok(status) => ApiResponse::ok(status),
        Err(e) => ApiResponse::err(e),
    }
}

#[tauri::command]
pub async fn network_profile_request_wifi_permission() -> ApiResponse<serde_json::Value> {
    #[cfg(target_os = "android")]
    return match crate::runtime::proxy::android_bridge::request_wifi_scene_permission().await {
        Ok(granted) => ApiResponse::ok(serde_json::json!({ "granted": granted })),
        Err(error) => ApiResponse::err(error),
    };
    #[cfg(not(target_os = "android"))]
    ApiResponse::err("Wi-Fi permission request is only available on Android")
}
