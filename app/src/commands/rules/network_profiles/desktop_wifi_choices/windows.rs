use std::ffi::c_void;
use std::ptr::{self, NonNull};

use serde::Deserialize;
use windows::core::{Error, HRESULT, PCWSTR, WIN32_ERROR};
use windows::Networking::Connectivity::{
    ConnectionProfile, ConnectionProfileFilter, NetworkInformation,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_NOT_CONNECTED, ERROR_SERVICE_DISABLED, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NOT_ACTIVE, ERROR_SUCCESS, HANDLE,
};
use windows_sys::Win32::NetworkManagement::WiFi::{
    WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanGetProfile, WlanGetProfileList,
    WlanOpenHandle, WLAN_INTERFACE_INFO, WLAN_PROFILE_INFO,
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
        code if code == WIN32_ERROR(ERROR_ACCESS_DENIED).to_hresult() => {
            WifiReadIssue::AccessDenied
        }
        code if [
            ERROR_SERVICE_DISABLED,
            ERROR_SERVICE_DOES_NOT_EXIST,
            ERROR_SERVICE_NOT_ACTIVE,
        ]
        .map(|code| WIN32_ERROR(code).to_hresult())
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
        Err(error) if error.code() == WIN32_ERROR(ERROR_NOT_CONNECTED).to_hresult() => Ok(None),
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
    let profiles = NetworkInformation::FindConnectionProfilesAsync(&filter)?.join()?;
    Ok(profile_ssids(profiles.Size(), |index| {
        profiles.GetAt(index)
    }))
}

fn read_connected_ssids() -> (Vec<String>, Option<WifiReadIssue>) {
    // SAFETY: Called on a blocking thread. Balance successful initialization
    // on the same thread after all WinRT objects have been released.
    if let Err(error) = unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
        return (Vec::new(), Some(classify(error)));
    }
    let _apartment = Apartment;
    connected_ssids().unwrap_or_else(|error| (Vec::new(), Some(classify(error))))
}

fn wlan_result(code: u32) -> Result<(), WifiReadIssue> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(classify_hresult(WIN32_ERROR(code).to_hresult()))
    }
}

struct WlanHandle(HANDLE);

impl WlanHandle {
    fn open() -> Result<Self, WifiReadIssue> {
        let mut version = 0;
        let mut handle = ptr::null_mut();
        // SAFETY: Both outputs are live on the calling thread; the reserved pointer is null.
        wlan_result(unsafe { WlanOpenHandle(2, ptr::null(), &mut version, &mut handle) })?;
        Ok(Self(handle))
    }

    fn saved_ssids(&self) -> Result<(Vec<String>, Option<WifiReadIssue>), WifiReadIssue> {
        let interfaces = WlanBuffer::read(|out| {
            // SAFETY: The WLAN handle is live, and `out` points to the buffer output slot.
            unsafe { WlanEnumInterfaces(self.0, ptr::null(), out) }
        })?;
        let list = interfaces.0.as_ptr();
        // SAFETY: The OS returns a header and `dwNumberOfItems` trailing interface
        // entries. Keep the allocation live for the read loop.
        let interfaces = unsafe {
            std::slice::from_raw_parts(
                ptr::addr_of!((*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>(),
                (*list).dwNumberOfItems as usize,
            )
        };
        let mut saved = Vec::new();
        let mut issue = None;
        for interface in interfaces {
            let (names, read_issue) = self.interface_ssids(interface);
            saved.extend(names);
            issue = issue.max(read_issue);
        }
        Ok((saved, issue))
    }

    fn interface_ssids(
        &self,
        interface: &WLAN_INTERFACE_INFO,
    ) -> (Vec<String>, Option<WifiReadIssue>) {
        let profiles = WlanBuffer::read(|out| {
            // SAFETY: The interface GUID belongs to this live handle, and `out` is writable.
            unsafe { WlanGetProfileList(self.0, &interface.InterfaceGuid, ptr::null(), out) }
        });
        let entries = profiles.as_ref().map(|profiles| {
            let list = profiles.0.as_ptr();
            // SAFETY: The profile buffer owns the trailing entries until collection finishes.
            unsafe {
                std::slice::from_raw_parts(
                    ptr::addr_of!((*list).ProfileInfo).cast::<WLAN_PROFILE_INFO>(),
                    (*list).dwNumberOfItems as usize,
                )
            }
        });
        collect_ssids(entries.map_err(|issue| *issue), |profile| {
            self.profile_ssids(interface, profile)
        })
    }

    fn profile_ssids(
        &self,
        interface: &WLAN_INTERFACE_INFO,
        profile: &WLAN_PROFILE_INFO,
    ) -> Result<Vec<String>, WifiReadIssue> {
        // Never request the plaintext credential. Decode this profile in memory and
        // return only SSIDs, including when the XML contains protected key material.
        let mut flags = 0;
        let xml = WlanBuffer::read(|out| {
            // SAFETY: The profile name is a nul-terminated member of the live profile list.
            unsafe {
                WlanGetProfile(
                    self.0,
                    &interface.InterfaceGuid,
                    profile.strProfileName.as_ptr(),
                    ptr::null(),
                    out,
                    &mut flags,
                    ptr::null_mut(),
                )
            }
        })?;
        // SAFETY: WlanGetProfile returns a nul-terminated UTF-16 string owned by `xml`.
        let text =
            unsafe { PCWSTR(xml.0.as_ptr()).to_string() }.map_err(|_| WifiReadIssue::ReadFailed)?;
        saved_profile_ssids(&text)
    }
}

impl Drop for WlanHandle {
    fn drop(&mut self) {
        // SAFETY: This handle was opened by WlanOpenHandle and is closed once.
        unsafe { WlanCloseHandle(self.0, ptr::null()) };
    }
}

struct WlanBuffer<T>(NonNull<T>);

impl<T> WlanBuffer<T> {
    fn read(call: impl FnOnce(*mut *mut T) -> u32) -> Result<Self, WifiReadIssue> {
        let mut buffer = ptr::null_mut();
        wlan_result(call(&mut buffer))?;
        NonNull::new(buffer)
            .map(Self)
            .ok_or(WifiReadIssue::ReadFailed)
    }
}

impl<T> Drop for WlanBuffer<T> {
    fn drop(&mut self) {
        // SAFETY: The successful WLAN call allocated this output buffer.
        unsafe { WlanFreeMemory(self.0.as_ptr().cast::<c_void>()) };
    }
}

#[derive(Deserialize)]
enum ProfileXml {
    #[serde(rename = "WLANProfile")]
    Profile {
        #[serde(rename = "SSIDConfig", default)]
        configs: Vec<SsidConfig>,
    },
}

#[derive(Deserialize)]
struct SsidConfig {
    #[serde(rename = "SSID", default)]
    ssids: Vec<ProfileSsid>,
}

#[derive(Deserialize)]
struct ProfileSsid {
    hex: Option<String>,
    name: Option<String>,
}

impl ProfileSsid {
    fn into_name(self) -> Option<String> {
        let Some(hex) = self.hex.as_deref() else {
            return self.name;
        };
        let hex = hex.trim().as_bytes();
        let (pairs, remainder) = hex.as_chunks::<2>();
        // The octets are authoritative when present. An SSID that cannot be
        // represented in the app's UTF-8 condition has no selectable name.
        if hex.is_empty()
            || hex.len() > 64
            || !remainder.is_empty()
            || !hex.iter().all(u8::is_ascii_hexdigit)
        {
            return None;
        }
        let bytes: Option<Vec<u8>> = pairs
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect();
        String::from_utf8(bytes?).ok()
    }
}

fn saved_profile_ssids(text: &str) -> Result<Vec<String>, WifiReadIssue> {
    let ProfileXml::Profile { configs } =
        quick_xml::de::from_str(text).map_err(|_| WifiReadIssue::ReadFailed)?;
    Ok(configs
        .into_iter()
        .flat_map(|config| config.ssids)
        .filter_map(ProfileSsid::into_name)
        .collect())
}

pub(crate) fn wifi_choices() -> WifiChoices {
    let (connected, connected_issue) = read_connected_ssids();
    let (saved, saved_issue) = WlanHandle::open()
        .and_then(|handle| handle.saved_ssids())
        .unwrap_or_else(|issue| (Vec::new(), Some(issue)));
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
            classify_hresult(WIN32_ERROR(ERROR_ACCESS_DENIED).to_hresult()),
            WifiReadIssue::AccessDenied
        );
        assert_eq!(
            classify_hresult(WIN32_ERROR(ERROR_SERVICE_NOT_ACTIVE).to_hresult()),
            WifiReadIssue::ServiceUnavailable
        );
        assert_eq!(classify_hresult(HRESULT(-1)), WifiReadIssue::ReadFailed);
    }

    #[test]
    fn saved_profile_reports_ssids_instead_of_its_title() {
        let xml = r#"<?xml version="1.0"?>
          <WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
            <name>Manual profile title</name>
            <SSIDConfig>
              <SSID><hex>536176656420C3A9</hex><name>Different name</name></SSID>
              <SSID><name>  Office &amp; Caf&#233;  </name></SSID>
              <SSID><hex>FF</hex><name>Lossy display name</name></SSID>
              <SSID><hex>+A</hex><name>Invalid hex fallback</name></SSID>
            </SSIDConfig>
            <SSIDConfig><SSID><name>Second config</name></SSID></SSIDConfig>
            <MSM><security><sharedKey><keyMaterial>unused</keyMaterial></sharedKey></security></MSM>
          </WLANProfile>"#;
        assert_eq!(
            saved_profile_ssids(xml).unwrap(),
            ["Saved é", "  Office & Café  ", "Second config"]
        );
        assert!(
            saved_profile_ssids("<WLANProfile><name>Profile only</name></WLANProfile>")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            saved_profile_ssids("<WLANProfile><SSIDConfig></WLANProfile>"),
            Err(WifiReadIssue::ReadFailed)
        );
    }
}
