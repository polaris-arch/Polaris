use windows::Networking::Connectivity::{
    ConnectionProfile, ConnectionProfileFilter, NetworkInformation,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

use super::WifiChoices;

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: This guard is local to the thread that initialized WinRT.
        unsafe { RoUninitialize() };
    }
}

fn ssid(profile: &ConnectionProfile) -> Option<String> {
    let wlan = profile.WlanConnectionProfileDetails().ok()?;
    String::from_utf16(&wlan.GetConnectedSsid().ok()?).ok()
}

fn profile_ssids(
    count: u32,
    profile_at: impl Fn(u32) -> windows::core::Result<ConnectionProfile>,
) -> Vec<String> {
    (0..count)
        .filter_map(|index| ssid(&profile_at(index).ok()?))
        .collect()
}

fn connected_ssids() -> windows::core::Result<Vec<String>> {
    let filter = ConnectionProfileFilter::new()?;
    filter.SetIsWlanConnectionProfile(true)?;
    filter.SetIsConnected(true)?;
    let profiles = NetworkInformation::FindConnectionProfilesAsync(&filter)?.get()?;
    Ok(profile_ssids(profiles.Size()?, |index| {
        profiles.GetAt(index)
    }))
}

pub(super) fn wifi_choices() -> Result<WifiChoices, &'static str> {
    let unavailable = "Windows Wi-Fi information is unavailable";
    // SAFETY: Called on a blocking thread. Balance successful initialization
    // on the same thread after all WinRT objects have been released.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|_| unavailable)?;
    let _apartment = Apartment;
    let connected = connected_ssids();
    // GetConnectionProfiles also returns known profiles without a live session.
    // Use only each profile's SSID property, including for remembered networks.
    let saved = NetworkInformation::GetConnectionProfiles().and_then(|profiles| {
        Ok(profile_ssids(profiles.Size()?, |index| {
            profiles.GetAt(index)
        }))
    });
    if connected.is_err() && saved.is_err() {
        return Err(unavailable);
    }
    Ok(WifiChoices {
        connected: connected.unwrap_or_default(),
        saved: saved.unwrap_or_default(),
    })
}
