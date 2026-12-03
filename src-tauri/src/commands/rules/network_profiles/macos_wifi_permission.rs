use std::cell::{OnceCell, RefCell};
use std::time::Duration;

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSApplication;
use objc2_core_location::{CLAuthorizationStatus, CLLocationManager, CLLocationManagerDelegate};
use objc2_foundation::{NSArray, NSData, NSObject, NSObjectProtocol};
use tokio::sync::oneshot;

use super::WifiChoices;

#[link(name = "CoreWLAN", kind = "framework")]
unsafe extern "C" {
    #[link_name = "OBJC_CLASS_$_CWWiFiClient"]
    static WIFI_CLIENT: AnyClass;
}

// CWInterfaceMode is an NSInteger in the CoreWLAN SDK.
const CW_INTERFACE_MODE_STATION: isize = 1;

pub(super) fn wifi_choices() -> Result<WifiChoices, String> {
    // SAFETY: These message signatures are from CoreWLAN and Foundation.
    // The linked class reference keeps CoreWLAN loaded in release builds.
    Ok(autoreleasepool(|_| unsafe {
        let client: Retained<NSObject> = msg_send![&WIFI_CLIENT, sharedWiFiClient];
        let interfaces: Option<Retained<NSArray<NSObject>>> = msg_send![&*client, interfaces];
        let mut choices = WifiChoices {
            connected: Vec::new(),
            saved: Vec::new(),
        };
        let Some(interfaces) = interfaces else {
            return choices;
        };
        for interface in interfaces.to_vec() {
            let mode: isize = msg_send![&*interface, interfaceMode];
            if mode == CW_INTERFACE_MODE_STATION {
                let ssid: Option<Retained<NSData>> = msg_send![&*interface, ssidData];
                push_ssid(&mut choices.connected, ssid);
            }
            let configuration: Option<Retained<NSObject>> = msg_send![&*interface, configuration];
            let Some(configuration) = configuration else {
                continue;
            };
            let profiles: Option<Retained<NSObject>> = msg_send![&*configuration, networkProfiles];
            let Some(profiles) = profiles else {
                continue;
            };
            let profiles: Retained<NSArray<NSObject>> = msg_send![&*profiles, array];
            for profile in profiles.to_vec() {
                let ssid: Option<Retained<NSData>> = msg_send![&*profile, ssidData];
                push_ssid(&mut choices.saved, ssid);
            }
        }
        choices
    }))
}

fn push_ssid(names: &mut Vec<String>, data: Option<Retained<NSData>>) {
    let Some(data) = data.filter(|data| (1..=32).contains(&data.len())) else {
        return;
    };
    let Ok(name) = String::from_utf8(data.to_vec()) else {
        return;
    };
    if !names.contains(&name) {
        names.push(name);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Permission {
    ServicesDisabled,
    NotDetermined,
    Denied,
    Restricted,
    Authorized,
    ReadFailed,
    TimedOut,
}

impl Permission {
    pub(super) fn granted(self) -> Option<bool> {
        match self {
            Self::Authorized => Some(true),
            Self::Denied | Self::Restricted | Self::ServicesDisabled => Some(false),
            Self::NotDetermined | Self::ReadFailed | Self::TimedOut => None,
        }
    }
}

pub(super) async fn permission_status(app: tauri::AppHandle, request: bool) -> Permission {
    if let Err(status) = check_location_services().await {
        return status;
    }
    let (send, reply) = oneshot::channel();
    if app
        .run_on_main_thread(move || check_or_request(request, send))
        .is_err()
    {
        return Permission::ReadFailed;
    }
    let deadline = Duration::from_secs(if request { 120 } else { 3 });
    match tokio::time::timeout(deadline, reply).await {
        // Core Location also reports Denied when the system-wide switch changes.
        Ok(Ok(Permission::Denied)) if request => check_location_services()
            .await
            .err()
            .unwrap_or(Permission::Denied),
        Ok(Ok(status)) => status,
        Ok(Err(_)) => Permission::ReadFailed,
        Err(_) => Permission::TimedOut,
    }
}

async fn check_location_services() -> Result<(), Permission> {
    // Core Location may synchronously query the system service. Call off the main thread.
    let read = tokio::task::spawn_blocking(|| {
        autoreleasepool(|_| unsafe { CLLocationManager::locationServicesEnabled_class() })
    });
    match tokio::time::timeout(Duration::from_secs(3), read).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(Permission::ServicesDisabled),
        Ok(Err(_)) => Err(Permission::ReadFailed),
        Err(_) => Err(Permission::TimedOut),
    }
}

pub(super) async fn open_location_settings() -> Result<(), String> {
    const LOCATION_SETTINGS: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices";
    let mut open = tokio::process::Command::new("/usr/bin/open");
    let child = open.arg(LOCATION_SETTINGS).kill_on_drop(true).status();
    let status = tokio::time::timeout(Duration::from_secs(5), child)
        .await
        .map_err(|_| "Opening Location Services timed out")?
        .map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("Could not open Location Services".into())
    }
}

type Reply = oneshot::Sender<Permission>;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<Reply>>]
    struct WifiPermissionDelegate;

    unsafe impl NSObjectProtocol for WifiPermissionDelegate {}

    unsafe impl CLLocationManagerDelegate for WifiPermissionDelegate {
        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        #[allow(non_snake_case, reason = "method name from the Core Location delegate binding")]
        fn locationManagerDidChangeAuthorization(&self, manager: &CLLocationManager) {
            let status = authorization(manager);
            if status != Permission::NotDetermined {
                if let Some(reply) = self.ivars().take() {
                    let _ = reply.send(status);
                }
            }
        }
    }
);

thread_local! {
    // Core Location holds its delegate weakly. Both objects stay on the main run loop.
    static LOCATION: OnceCell<(Retained<CLLocationManager>, Retained<WifiPermissionDelegate>)> =
        const { OnceCell::new() };
}

fn authorization(manager: &CLLocationManager) -> Permission {
    match unsafe { manager.authorizationStatus() } {
        CLAuthorizationStatus::AuthorizedAlways | CLAuthorizationStatus::AuthorizedWhenInUse => {
            Permission::Authorized
        }
        CLAuthorizationStatus::NotDetermined => Permission::NotDetermined,
        CLAuthorizationStatus::Denied => Permission::Denied,
        CLAuthorizationStatus::Restricted => Permission::Restricted,
        _ => Permission::ReadFailed,
    }
}

fn check_or_request(request: bool, reply: Reply) {
    let Some(main) = MainThreadMarker::new() else {
        let _ = reply.send(Permission::ReadFailed);
        return;
    };
    LOCATION.with(|location| {
        let (manager, delegate) = location.get_or_init(|| {
            let delegate = WifiPermissionDelegate::alloc(main).set_ivars(RefCell::default());
            let delegate: Retained<WifiPermissionDelegate> =
                unsafe { msg_send![super(delegate), init] };
            let manager = unsafe { CLLocationManager::new() };
            unsafe { manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
            (manager, delegate)
        });
        let status = authorization(manager);
        if !request || status != Permission::NotDetermined {
            let _ = reply.send(status);
            return;
        }
        if !NSApplication::sharedApplication(main).isActive() || reply.is_closed() {
            let _ = reply.send(Permission::ReadFailed);
            return;
        }
        if delegate
            .ivars()
            .borrow()
            .as_ref()
            .is_some_and(|reply| !reply.is_closed())
        {
            let _ = reply.send(Permission::NotDetermined);
            return;
        }
        delegate.ivars().replace(Some(reply));
        // The delegate also receives an initial status. Only a determined result completes the request.
        unsafe { manager.requestWhenInUseAuthorization() };
    });
}
