//! Admit privacy settings from the active iOS scene.
use std::sync::atomic::Ordering;

use crate::{
    commands::privacy_auth,
    i18n,
    ios_product::Product,
    slint_host::{privacy_settings, words},
};

pub(super) use privacy_settings::{Operation, PrivacySettings};

#[derive(Clone, Copy)]
pub(super) struct Admission {
    attachment: u64,
    interruption: u64,
}

impl Admission {
    pub(super) fn capture() -> Option<Self> {
        let attachment = super::super::ACTIVE_ATTACHMENT.load(Ordering::Acquire);
        (attachment != 0).then(|| Self {
            attachment,
            interruption: super::super::PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire),
        })
    }

    pub(super) fn begins(self) -> bool {
        if self.attachment != super::super::ACTIVE_ATTACHMENT.load(Ordering::Acquire) {
            return false;
        }
        self.is_current()
    }

    fn is_current(self) -> bool {
        if self.attachment != super::super::LAST_ATTACHMENT.load(Ordering::Acquire)
            || self.interruption != super::super::PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire)
        {
            return false;
        }
        if super::super::polaris_ios_privacy_locked() {
            return false;
        }
        true
    }
}

pub(super) async fn run(
    product: &Product,
    operation: Operation,
    admission: Admission,
) -> privacy_settings::Receipt {
    extern "C" {
        fn polaris_ios_privacy_preference_changed(attachment: u64);
    }
    let reason = words(
        i18n::runtime_lang(Some(&product.runtime)),
        "privacy",
        "authReasonToggle",
    );
    privacy_settings::run(
        &product.runtime,
        operation,
        admission.begins(),
        || admission.is_current(),
        privacy_auth::native_ios_availability,
        privacy_auth::native_ios_authenticate(reason),
        || {
            super::super::refresh_quick_controls_after_privacy_change(product);
            // Swift dispatches to the main actor and checks the scene attachment.
            unsafe { polaris_ios_privacy_preference_changed(admission.attachment) };
        },
    )
    .await
}
