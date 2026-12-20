//! Saved scene status and user-initiated Wi-Fi queries.

#[cfg(any(target_os = "windows", target_os = "linux"))]
mod desktop_wifi_choices;

#[cfg(target_os = "macos")]
mod macos_wifi_permission;

use tauri::State;

use crate::response::ApiResponse;
use crate::runtime::AppRuntime;
use polaris_config_engine::builder::network_env::{BuiltinDhcpStatus, ResolvedProbe};
use polaris_config_engine::user_config::network_profile::is_valid_wifi_ssid;

/// Names exposed to the current OS user for configuring a scene.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WifiChoices {
    pub(crate) connected: Vec<String>,
    pub(crate) saved: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) connected_issue: Option<WifiReadIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) saved_issue: Option<WifiReadIssue>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WifiReadIssue {
    ReadFailed,
    ServiceUnavailable,
    AccessDenied,
    LocationDisabled,
}

#[tauri::command]
pub async fn network_profile_wifi_choices() -> ApiResponse<WifiChoices> {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    let read = || Ok(desktop_wifi_choices::wifi_choices());
    #[cfg(target_os = "macos")]
    let read = macos_wifi_permission::wifi_choices;
    #[cfg(desktop)]
    let result = tokio::task::spawn_blocking(read)
        .await
        .map_err(|error| error.to_string())
        .and_then(std::convert::identity);
    #[cfg(target_os = "android")]
    let result = crate::runtime::proxy::android_bridge::wifi_choices().await;
    #[cfg(target_os = "ios")]
    let result = tauri_plugin_polaris_ios::wifi_choices()
        .await
        .map(|names| WifiChoices {
            connected: names.connected,
            saved: names.saved,
            ..WifiChoices::default()
        });
    match result {
        Ok(mut choices) => {
            for names in [&mut choices.connected, &mut choices.saved] {
                names.retain(|ssid| is_valid_wifi_ssid(ssid));
                names.sort_unstable();
                names.dedup();
            }
            ApiResponse::ok(choices)
        }
        Err(error) => ApiResponse::err(error),
    }
}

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
pub async fn network_profile_request_wifi_permission(
    app: tauri::AppHandle,
    check_only: Option<bool>,
    open_settings: Option<bool>,
) -> ApiResponse<serde_json::Value> {
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    #[cfg(target_os = "macos")]
    {
        if open_settings == Some(true) {
            return match macos_wifi_permission::open_location_settings().await {
                Ok(()) => ApiResponse::ok(serde_json::Value::Null),
                Err(error) => ApiResponse::err(error),
            };
        }
        let status = macos_wifi_permission::permission_status(app, check_only == Some(false)).await;
        ApiResponse::ok(serde_json::json!({ "granted": status.granted(), "state": status }))
    }
    #[cfg(target_os = "android")]
    {
        use crate::runtime::proxy::android_bridge;
        if open_settings == Some(true) {
            return match android_bridge::open_wifi_scene_settings().await {
                Ok(()) => ApiResponse::ok(serde_json::Value::Null),
                Err(error) => ApiResponse::err(error),
            };
        }
        let result = if check_only.unwrap_or_default() {
            android_bridge::wifi_scene_permission().await
        } else {
            android_bridge::request_wifi_scene_permission().await
        };
        match result {
            Ok(granted) => ApiResponse::ok(serde_json::json!({ "granted": granted })),
            Err(error) => ApiResponse::err(error),
        }
    }
    #[cfg(not(any(target_os = "android", target_os = "macos")))]
    {
        let _ = (check_only, open_settings);
        ApiResponse::err("Wi-Fi permission request is unavailable on this platform")
    }
}
