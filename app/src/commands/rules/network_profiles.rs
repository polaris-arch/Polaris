//! Saved scene status and user-initiated Wi-Fi queries.

#[cfg(any(target_os = "windows", target_os = "linux"))]
mod desktop_wifi_choices;

#[cfg(target_os = "macos")]
mod macos_wifi_permission;

use crate::runtime::AppRuntime;
use polaris_config_engine::builder::network_env::ResolvedProbe;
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

pub(crate) async fn read_scene_wifi_choices() -> Result<WifiChoices, String> {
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
    let result = polaris_ios_services::wifi_choices()
        .await
        .map(|names| WifiChoices {
            connected: names.connected,
            saved: names.saved,
            ..WifiChoices::default()
        });
    let mut choices = result?;
    for names in [&mut choices.connected, &mut choices.saved] {
        names.retain(|ssid| is_valid_wifi_ssid(ssid));
        names.sort_unstable();
        names.dedup();
    }
    Ok(choices)
}

#[derive(Default)]
pub(crate) struct SceneWifiPermission {
    pub(crate) message: &'static str,
    pub(crate) may_request: bool,
    pub(crate) settings_label: &'static str,
}

pub(crate) async fn scene_wifi_permission(
    _choices: &WifiChoices,
    _request: bool,
) -> SceneWifiPermission {
    #[cfg(target_os = "macos")]
    {
        use macos_wifi_permission::Permission::*;
        let status = macos_wifi_permission::permission_status(_request, |action| {
            slint::invoke_from_event_loop(action).is_ok()
        })
        .await;
        if status == Authorized {
            return SceneWifiPermission::default();
        }
        return SceneWifiPermission {
            message: match status {
                Authorized => "",
                ServicesDisabled => "macWifiServicesDisabled",
                NotDetermined => "macWifiPermissionHint",
                Denied => "macWifiPermissionDenied",
                Restricted => "macWifiPermissionRestricted",
                ReadFailed => "macWifiPermissionReadFailed",
                TimedOut => "macWifiPermissionTimedOut",
            },
            may_request: status == NotDetermined,
            settings_label: if matches!(status, ServicesDisabled | Denied) {
                "macWifiOpenSettings"
            } else {
                ""
            },
        };
    }
    #[cfg(target_os = "android")]
    {
        use crate::runtime::proxy::android_bridge;
        if _request {
            return match android_bridge::request_wifi_scene_permission().await {
                Ok(true) => SceneWifiPermission::default(),
                Ok(false) => SceneWifiPermission {
                    message: "wifiPermissionDenied",
                    may_request: true,
                    settings_label: "wifiOpenAndroidSettings",
                },
                Err(_) => SceneWifiPermission {
                    message: "wifiPermissionFailed",
                    may_request: true,
                    ..Default::default()
                },
            };
        }
        if _choices.connected_issue == Some(WifiReadIssue::LocationDisabled) {
            return SceneWifiPermission {
                settings_label: "wifiOpenAndroidSettings",
                ..Default::default()
            };
        }
        if _choices.connected_issue == Some(WifiReadIssue::AccessDenied)
            && android_bridge::wifi_scene_permission().await == Ok(false)
        {
            return SceneWifiPermission {
                message: "wifiPermissionHint",
                may_request: true,
                ..Default::default()
            };
        }
    }
    #[cfg(not(target_os = "macos"))]
    SceneWifiPermission::default()
}

pub(crate) async fn open_scene_wifi_settings() -> Result<(), &'static str> {
    #[cfg(target_os = "macos")]
    return macos_wifi_permission::open_location_settings()
        .await
        .map_err(|_| "macWifiSettingsManual");
    #[cfg(target_os = "android")]
    return crate::runtime::proxy::android_bridge::open_wifi_scene_settings()
        .await
        .map_err(|_| "wifiSettingsOpenFailed");
    #[cfg(not(any(target_os = "macos", target_os = "android")))]
    Err("wifiSettingsOpenFailed")
}

/// Read the exact published scene conditions against the current Core observation.
pub(crate) async fn read_runtime_network_profiles(
    state: &AppRuntime,
    config: &serde_json::Value,
) -> Result<Vec<ResolvedProbe>, String> {
    let list = state.proxy().network_profile_resolved_sources(config)?;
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
    Ok(list)
}
