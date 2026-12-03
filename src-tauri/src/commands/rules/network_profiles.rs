//! Saved scene status and user-initiated Wi-Fi queries.

#[cfg(any(target_os = "windows", target_os = "linux"))]
mod desktop_wifi_choices;

#[cfg(target_os = "macos")]
mod macos_wifi_permission;

use tauri::State;

use crate::response::ApiResponse;
use crate::runtime::AppRuntime;
use polaris_config_engine::builder::network_env::{BuiltinDhcpStatus, ResolvedProbe};

/// Names exposed to the current OS user for configuring a scene.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct WifiChoices {
    pub(crate) connected: Vec<String>,
    pub(crate) saved: Vec<String>,
}

#[tauri::command]
pub async fn network_profile_wifi_choices() -> ApiResponse<WifiChoices> {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    let read = desktop_wifi_choices::wifi_choices;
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
        });
    match result {
        Ok(choices) => ApiResponse::ok(choices),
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
) -> ApiResponse<serde_json::Value> {
    #[cfg(not(target_os = "macos"))]
    drop(app);
    #[cfg(target_os = "macos")]
    let result = {
        let (send, reply) = tokio::sync::oneshot::channel();
        let request = !check_only.unwrap_or_default();
        if let Err(error) = app.run_on_main_thread(move || {
            macos_wifi_permission::check_or_request(request, send);
        }) {
            return ApiResponse::err(error.to_string());
        }
        match tokio::time::timeout(std::time::Duration::from_secs(120), reply).await {
            Ok(Ok(granted)) => granted,
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Ok(None),
        }
    };
    #[cfg(target_os = "android")]
    let result = if check_only.unwrap_or_default() {
        crate::runtime::proxy::android_bridge::wifi_scene_permission().await
    } else {
        crate::runtime::proxy::android_bridge::request_wifi_scene_permission().await
    }
    .map(Some);
    #[cfg(any(target_os = "android", target_os = "macos"))]
    return match result {
        Ok(granted) => ApiResponse::ok(serde_json::json!({ "granted": granted })),
        Err(error) => ApiResponse::err(error),
    };
    #[cfg(not(any(target_os = "android", target_os = "macos")))]
    {
        let _ = check_only;
        ApiResponse::err("Wi-Fi permission request is unavailable on this platform")
    }
}
