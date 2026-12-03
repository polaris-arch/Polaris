use std::cell::{OnceCell, RefCell};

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

type Reply = oneshot::Sender<Result<Option<bool>, String>>;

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
            let granted = authorization(manager);
            if granted.is_some() {
                if let Some(reply) = self.ivars().take() {
                    let _ = reply.send(Ok(granted));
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

fn authorization(manager: &CLLocationManager) -> Option<bool> {
    match unsafe { manager.authorizationStatus() } {
        CLAuthorizationStatus::AuthorizedAlways | CLAuthorizationStatus::AuthorizedWhenInUse => {
            Some(true)
        }
        CLAuthorizationStatus::Denied | CLAuthorizationStatus::Restricted => Some(false),
        _ => None,
    }
}

pub(super) fn check_or_request(request: bool, reply: Reply) {
    let Some(main) = MainThreadMarker::new() else {
        let _ = reply.send(Err("Location permission requires the main thread".into()));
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
        let granted = authorization(manager);
        if !request || granted.is_some() {
            let _ = reply.send(Ok(granted));
            return;
        }
        if !NSApplication::sharedApplication(main).isActive() {
            let _ = reply.send(Err("Location permission requires the foreground app".into()));
            return;
        }
        if delegate
            .ivars()
            .borrow()
            .as_ref()
            .is_some_and(|reply| !reply.is_closed())
        {
            let _ = reply.send(Ok(None));
            return;
        }
        delegate.ivars().replace(Some(reply));
        // The delegate also receives an initial status. Only a determined result completes the request.
        unsafe { manager.requestWhenInUseAuthorization() };
    });
}
