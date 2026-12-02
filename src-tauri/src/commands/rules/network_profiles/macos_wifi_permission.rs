use std::cell::{OnceCell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSApplication;
use objc2_core_location::{CLAuthorizationStatus, CLLocationManager, CLLocationManagerDelegate};
use objc2_foundation::{NSObject, NSObjectProtocol};
use tokio::sync::oneshot;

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
