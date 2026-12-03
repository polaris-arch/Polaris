use std::collections::HashMap;

use gtk::gio::{self, BusType, Cancellable, DBusCallFlags, DBusConnection};
use gtk::glib::variant::{FromVariant, ObjectPath, ToVariant};
use gtk::glib::Variant;

use super::WifiChoices;

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";

// The D-Bus enums NMDeviceState, NM80211Mode and NMSettingsConnectionFlags.
const ACTIVATED: u32 = 100;
const INFRASTRUCTURE: u32 = 2;
const PROFILE_UNSAVED: u32 = 0x01;
const PROFILE_GENERATED: u32 = 0x02;
const PROFILE_VOLATILE: u32 = 0x04;
const PROFILE_EXTERNAL: u32 = 0x08;

fn call<T: FromVariant>(
    bus: &DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<&Variant>,
) -> Option<T> {
    bus.call_sync(
        Some(NM),
        path,
        interface,
        method,
        args,
        None,
        DBusCallFlags::NO_AUTO_START,
        1_000,
        Cancellable::NONE,
    )
    .ok()?
    .get::<(T,)>()
    .map(|(value,)| value)
}

fn property<T: FromVariant>(
    bus: &DBusConnection,
    path: &str,
    interface: &str,
    name: &str,
) -> Option<T> {
    call::<Variant>(
        bus,
        path,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&(interface, name).to_variant()),
    )?
    .get()
}

fn is_connected_station(state: u32, mode: u32) -> bool {
    state == ACTIVATED && mode == INFRASTRUCTURE
}

fn connected_ssid(bus: &DBusConnection, device: &ObjectPath) -> Option<String> {
    let state = property(bus, device, DEVICE, "State")?;
    let mode = property(bus, device, WIRELESS, "Mode")?;
    // A device can expose an AP during activation or while running a hotspot.
    if !is_connected_station(state, mode) {
        return None;
    }
    let ap: ObjectPath = property(bus, device, WIRELESS, "ActiveAccessPoint")?;
    if ap.as_str() == "/" {
        return None;
    }
    let bytes: Vec<u8> = property(bus, &ap, ACCESS_POINT, "Ssid")?;
    String::from_utf8(bytes).ok()
}

type ConnectionSettings = HashMap<String, HashMap<String, Variant>>;

fn wifi_ssid(settings: &ConnectionSettings) -> Option<String> {
    let connection_type = settings.get("connection")?.get("type")?.str()?;
    if connection_type != "802-11-wireless" {
        return None;
    }
    let wifi = settings.get("802-11-wireless")?;
    if wifi
        .get("mode")
        .is_some_and(|mode| !matches!(mode.str(), Some("" | "infrastructure")))
    {
        return None;
    }
    let bytes = wifi.get("ssid")?.get::<Vec<u8>>()?;
    String::from_utf8(bytes).ok()
}

fn is_saved_profile(unsaved: bool, flags: u32) -> bool {
    !unsaved
        && flags & (PROFILE_UNSAVED | PROFILE_GENERATED | PROFILE_VOLATILE | PROFILE_EXTERNAL) == 0
}

fn saved_ssid(bus: &DBusConnection, path: &ObjectPath) -> Option<String> {
    // NetworkManager's GetSettings excludes secrets; the real SSID is a byte
    // array under 802-11-wireless, independent of the user-visible profile name.
    let settings = call(bus, path, PROFILE, "GetSettings", None)?;
    let ssid = wifi_ssid(&settings)?;
    let unsaved = property(bus, path, PROFILE, "Unsaved")?;
    let flags = property(bus, path, PROFILE, "Flags")?;
    is_saved_profile(unsaved, flags).then_some(ssid)
}

pub(super) fn wifi_choices() -> Result<WifiChoices, &'static str> {
    let unavailable = "NetworkManager Wi-Fi information is unavailable";
    let bus = gio::bus_get_sync(BusType::System, Cancellable::NONE).map_err(|_| unavailable)?;
    let devices = call::<Vec<ObjectPath>>(&bus, ROOT, NM, "GetDevices", None);
    let profiles = call::<Vec<ObjectPath>>(&bus, SETTINGS_PATH, SETTINGS, "ListConnections", None);
    if devices.is_none() && profiles.is_none() {
        return Err(unavailable);
    }
    Ok(WifiChoices {
        connected: devices
            .unwrap_or_default()
            .iter()
            .filter_map(|device| connected_ssid(&bus, device))
            .collect(),
        saved: profiles
            .unwrap_or_default()
            .iter()
            .filter_map(|path| saved_ssid(&bus, path))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_name_is_the_wifi_ssid_bytes() {
        let reply = |connection_type: &str, ssid: &[u8], mode: Option<&str>| {
            let mut wifi = HashMap::from([("ssid".into(), ssid.to_vec().to_variant())]);
            if let Some(mode) = mode {
                wifi.insert("mode".into(), mode.to_variant());
            }
            let settings = ConnectionSettings::from([
                (
                    "connection".into(),
                    HashMap::from([
                        ("id".into(), "Saved Profile Display Name".to_variant()),
                        ("type".into(), connection_type.to_variant()),
                    ]),
                ),
                ("802-11-wireless".into(), wifi),
            ]);
            (settings,)
                .to_variant()
                .get::<(ConnectionSettings,)>()
                .unwrap()
                .0
        };
        for mode in [None, Some(""), Some("infrastructure")] {
            assert_eq!(
                wifi_ssid(&reply("802-11-wireless", b" Study:WiFi ", mode)).as_deref(),
                Some(" Study:WiFi "),
            );
        }
        for mode in ["ap", "mesh", "adhoc"] {
            assert_eq!(
                wifi_ssid(&reply("802-11-wireless", b" Study:WiFi ", Some(mode))),
                None,
            );
        }
        assert_eq!(
            wifi_ssid(&reply("802-3-ethernet", b" Study:WiFi ", None)),
            None
        );
        assert_eq!(wifi_ssid(&reply("802-11-wireless", &[0xff], None)), None);
    }

    #[test]
    fn connected_requires_activated_infrastructure_and_saved_requires_persistence() {
        assert!(is_connected_station(100, 2));
        assert!(!is_connected_station(50, 2));
        for mode in [0, 1, 3, 4] {
            assert!(!is_connected_station(100, mode));
        }
        assert!(is_saved_profile(false, 0));
        assert!(!is_saved_profile(true, 0));
        for flags in [0x01, 0x02, 0x04, 0x08] {
            assert!(!is_saved_profile(false, flags));
        }
    }
}
