use std::ffi::{c_char, CString};

use crate::{i18n, ios_product, slint_host};

pub(super) fn saved_preference() -> Option<bool> {
    slint_host::services::mobile_notification_preference(&ios_product::current()?.runtime)
}

#[no_mangle]
extern "C" fn polaris_ios_optional_alerts_enabled() -> bool {
    saved_preference() == Some(true)
}

pub(crate) fn notify_proxy_error(code: &str) {
    if let Some((_, key)) = slint_host::services::mobile_proxy_notice(code) {
        post_optional_alert(key, false);
    }
}

pub(crate) fn notify_tailscale_login() {
    if !super::polaris_ios_privacy_locked() {
        post_optional_alert(slint_host::services::MOBILE_TAILSCALE_LOGIN_NOTICE.1, true);
    }
}

fn post_optional_alert(key: &str, requires_unlocked: bool) {
    if !polaris_ios_optional_alerts_enabled() {
        return;
    }
    let language =
        i18n::runtime_lang(ios_product::current().map(|product| product.runtime.as_ref()));
    let text = &slint_host::locale_catalog(language)["notify"][key];
    let (Some(title), Some(body)) = (text["title"].as_str(), text["body"].as_str()) else {
        return;
    };
    let (Ok(title), Ok(body)) = (CString::new(title), CString::new(body)) else {
        return;
    };
    // Swift copies the fixed, localized text before dispatching to UIKit.
    unsafe { polaris_ios_post_optional_alert(title.as_ptr(), body.as_ptr(), requires_unlocked) };
}

extern "C" {
    fn polaris_ios_post_optional_alert(
        title: *const c_char,
        body: *const c_char,
        requires_unlocked: bool,
    );
}
