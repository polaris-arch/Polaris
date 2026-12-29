//! The original iOS VPN recovery operations remain separate from normal Connect.
use crate::{
    commands::proxy::{
        remove_runtime_ios_vpn_profile, start_runtime_proxy, RuntimeProxyStartIntent,
    },
    i18n::{self, Lang},
    ios_product,
    runtime::{
        proxy::{code, ProxyStatus},
        AppRuntime,
    },
    slint_host::words,
    ui_read::UiReadDispatch,
};
use polaris_slint_desktop_surface::{
    ApplicationPage, Dashboard, IosVpnRecovery, IosVpnRecoveryAction as Action,
};
use slint::ComponentHandle;
use std::{
    ffi::{c_char, CString},
    sync::atomic::Ordering,
};
use tokio::sync::oneshot;

pub(crate) fn vpn_read_unavailable(status: &ProxyStatus) -> bool {
    !status.running
        && !status.starting
        && !status.lifecycle_busy
        && matches!(
            status.ios_system_vpn,
            Some(crate::runtime::proxy::IosSystemVpnPhase::Unavailable)
        )
}

pub(crate) fn publish_vpn_recovery(ui: &Dashboard, status: &ProxyStatus) {
    let old = ui.get_ios_vpn_recovery();
    if let Ok(previous) = old.generation.as_str().parse::<u64>() {
        if previous > status.main_generation {
            return;
        }
        if previous < status.main_generation {
            ui.set_ios_vpn_recovery_feedback(Default::default());
        }
    }
    let generation = status.main_generation.to_string();
    let refusal = ui.get_ios_vpn_recovery_refused_generation();
    if status.running
        || status
            .ios_system_vpn
            .is_some_and(|phase| matches!(phase, crate::runtime::proxy::IosSystemVpnPhase::Ready))
    {
        ui.set_ios_vpn_recovery_refused_generation(Default::default());
    }
    let lang = language();
    let action = available(status);
    let (action, notice, proceed) = match action {
        Action::Recover if refusal.as_str() == generation => {
            (Action::Unavailable, "errors.iosRetirementUnknown", "")
        }
        Action::Recover => (
            action,
            "errors.iosPreviousOperationUnconfirmed",
            "mobileHome.iosVpnProfileRecover",
        ),
        Action::Check => (action, "errors.iosStopCleanupFailed", "common.refresh"),
        _ if vpn_read_unavailable(status) => (Action::Unavailable, "prerequisite.readyUnknown", ""),
        _ => (Action::Unavailable, "", ""),
    };
    ui.set_ios_vpn_recovery(IosVpnRecovery {
        action,
        generation: generation.into(),
        notice: recovery_text(lang, notice).into(),
        proceed: recovery_text(lang, proceed).into(),
        remove: recovery_text(lang, "mobileHome.iosVpnProfileRemove").into(),
        busy: old.busy,
    });
}

fn available(status: &ProxyStatus) -> Action {
    if status.running || status.starting || status.lifecycle_busy || status.ios_system_vpn.is_some()
    {
        return Action::Unavailable;
    }
    match status.error_code.as_deref() {
        Some(code::IOS_PREVIOUS_OPERATION_UNCONFIRMED) => Action::Recover,
        Some(code::IOS_STOP_CLEANUP_FAILED) => Action::Check,
        _ => Action::Unavailable,
    }
}

pub(super) fn bind(ui: &Dashboard) {
    let window = ui.as_weak();
    ui.on_ios_vpn_recovery_requested(move |action| {
        let Some(ui) = window.upgrade() else { return };
        let Some(product) = ios_product::current() else {
            return;
        };
        let mut shown = ui.get_ios_vpn_recovery();
        if shown.busy || ui.get_privacy_covered() || ui.get_page() != ApplicationPage::Home {
            return;
        }
        let expected = match action {
            Action::Recover | Action::Check => action,
            Action::RemoveProfile => Action::Recover,
            Action::Unavailable => return,
        };
        if shown.action != expected {
            return;
        }
        let Ok(generation) = shown.generation.as_str().parse::<u64>() else {
            return;
        };
        let attachment = super::ACTIVE_ATTACHMENT.load(Ordering::Acquire);
        if attachment == 0 || super::polaris_ios_privacy_locked() {
            return;
        }
        let interruption = super::PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire);
        shown.busy = true;
        ui.set_ios_vpn_recovery(shown);
        ui.set_ios_vpn_recovery_feedback(Default::default());
        let confirmation = (action == Action::RemoveProfile)
            .then(|| confirm_vpn_action(attachment, VpnAction::RemoveProfile));
        let window = ui.as_weak();
        product.executor.spawn(async move {
            let receipt = run(
                &product.runtime,
                action,
                expected,
                generation,
                attachment,
                interruption,
                confirmation,
            )
            .await;
            let _ = window.upgrade_in_event_loop(move |ui| {
                let mut shown = ui.get_ios_vpn_recovery();
                shown.busy = false;
                ui.set_ios_vpn_recovery(shown);
                if let Some(generation) = receipt.refused {
                    ui.set_ios_vpn_recovery_refused_generation(generation.to_string().into());
                }
                if let Some(status) = receipt.status {
                    publish_vpn_recovery(&ui, &status);
                }
                if let Some(key) = receipt.feedback {
                    let feedback = recovery_text(language(), key);
                    if ui.get_ios_vpn_recovery().notice.as_str() != feedback {
                        ui.set_ios_vpn_recovery_feedback(feedback.into());
                        ui.set_ios_vpn_recovery_feedback_ok(receipt.removed);
                    }
                }
            });
        });
    });
}

#[derive(Default)]
struct Receipt {
    status: Option<ProxyStatus>,
    refused: Option<u64>,
    removed: bool,
    feedback: Option<&'static str>,
}

async fn run(
    owner: &AppRuntime,
    action: Action,
    expected: Action,
    generation: u64,
    attachment: u64,
    interruption: u64,
    confirmation: Option<oneshot::Receiver<bool>>,
) -> Receipt {
    if let Some(confirmation) = confirmation {
        if confirmation.await != Ok(true) {
            return Receipt::default();
        }
    }
    let admits = || {
        super::ACTIVE_ATTACHMENT.load(Ordering::Acquire) == attachment
            && super::PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire) == interruption
            && !super::polaris_ios_privacy_locked()
    };
    if !admits() {
        return Receipt::default();
    }
    let status = read_status(owner).await;
    let current = status.as_ref().is_some_and(|value| {
        value.main_generation == generation
            && available(value) == expected
            && owner.proxy.core_generation() == generation
    });
    if action == Action::Check || !current || !admits() {
        return Receipt {
            status,
            ..Default::default()
        };
    }
    let mut receipt = Receipt::default();
    match action {
        Action::Recover => {
            let _background = polaris_ios_services::background_time().await;
            if !admits() || owner.proxy.core_generation() != generation {
                return receipt;
            }
            let reply = Box::pin(start_runtime_proxy(
                owner,
                RuntimeProxyStartIntent::IOS_LEGACY_RECOVERY,
                || i18n::t(language(), i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES),
            ))
            .await;
            if !reply.success {
                let code = reply.code.as_deref();
                if code == Some(code::IOS_RETIREMENT_UNKNOWN) {
                    receipt.refused = Some(owner.proxy.core_generation());
                }
                receipt.feedback = Some(recovery_feedback(code));
            }
        }
        Action::RemoveProfile => {
            let reply = remove_runtime_ios_vpn_profile(owner, Some(generation)).await;
            receipt.removed = reply.success;
            receipt.feedback = Some(if reply.success {
                "mobileHome.iosVpnProfileRemoved"
            } else {
                match reply.code.as_deref() {
                    Some(code::CORE_ADMISSION_BUSY) => "mobileHome.iosVpnProfileRemoveBusy",
                    Some(code::IOS_SESSION_ACTIVE) => "mobileHome.iosVpnProfileRemoveActive",
                    Some(code::IOS_PREVIOUS_OPERATION_UNCONFIRMED) => {
                        "mobileHome.iosVpnProfileRemoveUnsettled"
                    }
                    code => vpn_start_permission_key(code)
                        .unwrap_or("mobileHome.iosVpnProfileRemoveFailed"),
                }
            });
        }
        Action::Unavailable | Action::Check => {}
    }
    receipt.status = read_status(owner).await;
    receipt
}

async fn read_status(owner: &AppRuntime) -> Option<ProxyStatus> {
    UiReadDispatch::from_owner(owner)
        .ios_runtime_snapshot(|generation| {
            owner.proxy.activate_observed_ios_reads(generation);
        })
        .await
        .data
}

fn recovery_text(lang: Lang, key: &str) -> &'static str {
    key.split_once('.')
        .map_or("", |(section, name)| words(lang, section, name))
}

pub(crate) fn vpn_start_permission_text(lang: Lang, code: Option<&str>) -> Option<&'static str> {
    vpn_start_permission_key(code).map(|key| recovery_text(lang, key))
}

fn vpn_start_permission_key(code: Option<&str>) -> Option<&'static str> {
    match code {
        Some(code::IOS_FOREGROUND_REQUIRED) => Some("prerequisite.foregroundRequired"),
        Some(code::IOS_VPN_PERMISSION_DENIED) => Some("prerequisite.permissionDenied"),
        _ => None,
    }
}

fn recovery_feedback(code: Option<&str>) -> &'static str {
    if let Some(key) = vpn_start_permission_key(code) {
        return key;
    }
    match code {
        Some(code::IOS_SESSION_ACTIVE) => "errors.iosSessionActive",
        Some(code::IOS_RETIREMENT_UNKNOWN) => "errors.iosRetirementUnknown",
        Some(code::IOS_PREVIOUS_OPERATION_UNCONFIRMED) => "errors.iosPreviousOperationUnconfirmed",
        Some(code::IOS_LEGACY_RECOVERY_ARMED) => "errors.iosLegacyRecoveryArmed",
        Some(code::IOS_LEGACY_RECOVERY_EXIT_UNPROVEN) => "errors.iosLegacyRecoveryExitUnproven",
        Some(code::IOS_LEGACY_RECOVERY_UNAVAILABLE) => "errors.iosLegacyRecoveryUnavailable",
        Some("UNSAVED_CONFIG_CHANGES") => "prerequisite.saveConfiguration",
        _ => "errors.operationFailed",
    }
}

pub(super) fn connect_failure_text(code: Option<&str>) -> &'static str {
    recovery_text(language(), recovery_feedback(code))
}

fn language() -> Lang {
    i18n::runtime_lang(ios_product::current().map(|product| product.runtime.as_ref()))
}

/// Re-read the extension before asking to start a VPN. A live or uncertain
/// extension never grants permission to create another one.
pub(crate) async fn measurement_permission(
    window: &slint::Weak<Dashboard>,
    intent: &polaris_slint_desktop_surface::pages::PageIntent,
    observed: Option<crate::commands::speedtest::ObservedSpeedTest>,
) -> Option<crate::slint_host::actions::MeasurementPlan> {
    use crate::{runtime::proxy::IosSystemVpnPhase, slint_host::actions::MeasurementPlan};
    use polaris_slint_desktop_surface::pages::PageIntent;

    let product = ios_product::current()?;
    let attachment = super::ACTIVE_ATTACHMENT.load(Ordering::Acquire);
    let interruption = super::PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire);
    let page = window.upgrade()?.get_page();
    let revision = product.runtime.config().saved_revision();
    let active = || {
        attachment != 0
            && super::ACTIVE_ATTACHMENT.load(Ordering::Acquire) == attachment
            && super::PRIVACY_INTERRUPTION_EPOCH.load(Ordering::Acquire) == interruption
            && !super::polaris_ios_privacy_locked()
            && product.runtime.config().saved_revision() == revision
            && window
                .upgrade()
                .is_some_and(|ui| ui.get_page() == page && !ui.get_privacy_covered())
    };
    let status = product
        .executor
        .spawn(read_status(&product.runtime))
        .await
        .ok()
        .flatten();
    if !active() {
        return None;
    }
    let unavailable = || {
        if let Some(ui) = window.upgrade() {
            ui.set_action_feedback(recovery_text(language(), "prerequisite.readyUnknown").into());
        }
        None
    };
    let Some(status) = status else {
        return unavailable();
    };
    if status.starting || status.lifecycle_busy {
        return unavailable();
    }
    let current = match intent {
        PageIntent::MeasureCurrentNode(id) => Some(id.as_str()),
        _ => None,
    };
    if status.running {
        if observed.is_some()
            || (current.is_some() && current != status.actual_server_id.as_deref())
        {
            return unavailable();
        }
        return Some(MeasurementPlan::Existing);
    }
    if let Some(phase) = status.ios_system_vpn {
        if !matches!(phase, IosSystemVpnPhase::Ready) {
            return unavailable();
        }
        let Some(proof) = status.ios_measurement else {
            return unavailable();
        };
        if matches!(intent, PageIntent::CheckNetwork) {
            return Some(MeasurementPlan::Existing);
        }
        if let Some(expected) = observed.filter(|expected| {
            expected.matches_owner(status.main_generation, Some(proof.epoch.as_str()))
                && current.map_or(proof.pool, |id| proof.server_id.as_deref() == Some(id))
        }) {
            return Some(MeasurementPlan::Observed(expected));
        }
        return unavailable();
    }
    if observed.is_some() || available(&status) != Action::Unavailable {
        return unavailable();
    }
    let confirmed = confirm_vpn_action(attachment, VpnAction::StartForMeasurement).await;
    (confirmed == Ok(true)
        && active()
        && status.main_generation == product.runtime.proxy().core_generation())
    .then_some(MeasurementPlan::ConfirmedStart)
}

enum VpnAction {
    RemoveProfile,
    StartForMeasurement,
}

fn confirm_vpn_action(attachment: u64, action: VpnAction) -> oneshot::Receiver<bool> {
    let (send, receive) = oneshot::channel();
    let (title, message, confirm) = match action {
        VpnAction::RemoveProfile => (
            "mobileHome.iosVpnProfileRemove",
            "mobileHome.iosVpnProfileRemoveConfirm",
            "common.delete",
        ),
        VpnAction::StartForMeasurement => (
            "measurement.iosTitle",
            "measurement.iosWillStart",
            "mobileHome.connect",
        ),
    };
    let lang = language();
    let text = [title, message, "common.cancel", confirm]
        .map(|key| CString::new(recovery_text(lang, key)).unwrap_or_default());
    extern "C" fn completed(context: usize, confirmed: bool) {
        let send = unsafe { Box::from_raw(context as *mut oneshot::Sender<bool>) };
        let _ = send.send(confirmed);
    }
    // UIKit copies the labels synchronously and replies exactly once.
    unsafe {
        polaris_ios_confirm_vpn_action(
            attachment,
            text[0].as_ptr(),
            text[1].as_ptr(),
            text[2].as_ptr(),
            text[3].as_ptr(),
            matches!(action, VpnAction::RemoveProfile),
            Box::into_raw(Box::new(send)) as usize,
            completed,
        );
    }
    receive
}

extern "C" {
    fn polaris_ios_confirm_vpn_action(
        attachment: u64,
        title: *const c_char,
        message: *const c_char,
        cancel: *const c_char,
        confirm: *const c_char,
        destructive: bool,
        context: usize,
        reply: extern "C" fn(usize, bool),
    );
}
