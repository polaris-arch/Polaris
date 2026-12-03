use windows::core::{Error, HRESULT};
use windows::Networking::Connectivity::{
    ConnectionProfile, ConnectionProfileFilter, NetworkInformation,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_NOT_CONNECTED, ERROR_SERVICE_DISABLED, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE,
};

use super::{collect_ssids, WifiChoices, WifiReadIssue};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: This guard is local to the thread that initialized WinRT.
        unsafe { RoUninitialize() };
    }
}

fn classify_hresult(code: HRESULT) -> WifiReadIssue {
    match code {
        code if code == HRESULT::from_win32(ERROR_ACCESS_DENIED) => WifiReadIssue::AccessDenied,
        code if [
            ERROR_SERVICE_DISABLED,
            ERROR_SERVICE_DOES_NOT_EXIST,
            ERROR_SERVICE_NOT_ACTIVE,
        ]
        .map(HRESULT::from_win32)
        .contains(&code) =>
        {
            WifiReadIssue::ServiceUnavailable
        }
        _ => WifiReadIssue::ReadFailed,
    }
}

fn classify(error: Error) -> WifiReadIssue {
    classify_hresult(error.code())
}

fn ssid(profile: ConnectionProfile) -> Result<Option<String>, WifiReadIssue> {
    if !profile.IsWlanConnectionProfile().map_err(classify)? {
        return Ok(None);
    }
    let wlan = profile.WlanConnectionProfileDetails().map_err(classify)?;
    match wlan.GetConnectedSsid() {
        Ok(ssid) => Ok(String::from_utf16(&ssid).ok()),
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NOT_CONNECTED) => Ok(None),
        Err(error) => Err(classify(error)),
    }
}

fn profile_ssids(
    count: windows::core::Result<u32>,
    profile_at: impl Fn(u32) -> windows::core::Result<ConnectionProfile>,
) -> (Vec<String>, Option<WifiReadIssue>) {
    collect_ssids(count.map(|size| 0..size).map_err(classify), |index| {
        ssid(profile_at(index).map_err(classify)?)
    })
}

fn connected_ssids() -> windows::core::Result<(Vec<String>, Option<WifiReadIssue>)> {
    let filter = ConnectionProfileFilter::new()?;
    filter.SetIsWlanConnectionProfile(true)?;
    filter.SetIsConnected(true)?;
    let profiles = NetworkInformation::FindConnectionProfilesAsync(&filter)?.get()?;
    Ok(profile_ssids(profiles.Size(), |index| {
        profiles.GetAt(index)
    }))
}

pub(super) fn wifi_choices() -> WifiChoices {
    // SAFETY: Called on a blocking thread. Balance successful initialization
    // on the same thread after all WinRT objects have been released.
    if let Err(error) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        let issue = Some(classify(error));
        return WifiChoices {
            connected_issue: issue,
            saved_issue: issue,
            ..WifiChoices::default()
        };
    }
    let _apartment = Apartment;
    let unavailable = |error| (Vec::new(), Some(classify(error)));
    let (connected, connected_issue) = connected_ssids().unwrap_or_else(unavailable);
    // GetConnectionProfiles also returns known profiles without a live session.
    // Use only each profile's SSID property, including for remembered networks.
    let (saved, saved_issue) = NetworkInformation::GetConnectionProfiles()
        .map(|profiles| profile_ssids(profiles.Size(), |index| profiles.GetAt(index)))
        .unwrap_or_else(unavailable);
    WifiChoices {
        connected,
        connected_issue,
        saved,
        saved_issue,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_explicit_access_and_service_errors_separately() {
        assert_eq!(
            classify_hresult(HRESULT::from_win32(ERROR_ACCESS_DENIED)),
            WifiReadIssue::AccessDenied
        );
        assert_eq!(
            classify_hresult(HRESULT::from_win32(ERROR_SERVICE_NOT_ACTIVE)),
            WifiReadIssue::ServiceUnavailable
        );
        assert_eq!(classify_hresult(HRESULT(-1)), WifiReadIssue::ReadFailed);
    }
}
