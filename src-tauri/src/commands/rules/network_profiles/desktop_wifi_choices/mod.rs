#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

use polaris_config_engine::user_config::network_profile::is_valid_wifi_ssid;

use super::WifiChoices;

pub(super) fn wifi_choices() -> Result<WifiChoices, String> {
    let mut choices = platform::wifi_choices().map_err(str::to_owned)?;
    for names in [&mut choices.connected, &mut choices.saved] {
        names.retain(|ssid| is_valid_wifi_ssid(ssid));
        names.sort_unstable();
        names.dedup();
    }
    Ok(choices)
}
