use crate::{
    i18n::{self, Lang},
    runtime::{proxy::code, AppRuntime},
    slint_host::locale_catalog,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(super) struct Notice {
    category: &'static str,
    body_path: &'static [&'static str],
}

impl Notice {
    pub(super) const fn category(category: &'static str) -> Self {
        Self {
            category,
            body_path: &[],
        }
    }

    fn translated(self, lang: Lang) -> Option<(String, String)> {
        let catalog = locale_catalog(lang);
        let notice = &catalog["notify"][self.category];
        let body = if self.body_path.is_empty() {
            &notice["body"]
        } else {
            self.body_path
                .iter()
                .try_fold(catalog, |entry, key| entry.get(*key))?
        };
        Some((
            notice["title"].as_str()?.to_owned(),
            body.as_str()?.to_owned(),
        ))
    }
}

pub(super) fn proxy_notice(
    code: &str,
    start_failed: bool,
    start_feedback_owned: bool,
) -> Option<Notice> {
    let category = match code {
        code::PROCESS_EXITED | code::AUTO_RESTART_FAILED => "proxyError",
        code::SYSTEM_PROXY_FAILED | code::EXIT_MISMATCH => "proxyMisdirected",
        code::RULE_RESOURCES_MISSING => "ruleResourcesMissing",
        code::SYSTEM_DNS_TAKEOVER_FAILED if !start_failed || !start_feedback_owned => {
            return Some(Notice {
                category: "systemDnsTakeoverFailed",
                body_path: &["errors", "systemDnsTakeoverFailed"],
            });
        }
        _ if start_feedback_owned => return None,
        code::OUTBOUND_INTERFACE_UNAVAILABLE => "outboundInterfaceUnavailable",
        code::TUN_ROUTE_NOT_CAPTURED => "tunRouteNotCaptured",
        code::TUN_ADAPTER_MISSING => "tunAdapterMissing",
        code::HELPER_NOT_INSTALLED => "helperNotInstalled",
        code::ROOT_ORPHAN_BLOCKED => "rootOrphanBlocked",
        code::CORE_NOT_EXECUTABLE => "coreNotExecutable",
        code::CORE_BUNDLE_MISMATCH => "coreBundleMismatch",
        code::HELPER_CORE_OCCUPIED => "helperCoreOccupied",
        code::HELPER_CORE_ABSENT => "helperCoreAbsent",
        code::HELPER_CORE_INVALID => "helperCoreInvalid",
        code::HELPER_CORE_MISMATCH => "helperCoreMismatch",
        _ => {
            let body_path: &'static [&'static str] = match code {
                code::HELPER_CORE_REGISTRATION_UNAVAILABLE => {
                    &["errors", "helperCoreRegistrationUnavailable"]
                }
                code::HELPER_UPGRADE_REQUIRED => &["errors", "helperUpgradeRequired"],
                code::HELPER_USER_REGISTRATION_FAILED => {
                    &["helper", "actionError", "registrationFailed"]
                }
                code::CORE_ADMISSION_EXACT_OBJECT => {
                    &["helper", "coreAdmission", "unsupportedExactObject"]
                }
                code::CORE_ADMISSION_UNSUPPORTED_CAPABILITY => {
                    &["helper", "coreAdmission", "unsupportedCapability"]
                }
                code::CORE_ADMISSION_BUSY => &["helper", "coreAdmission", "busy"],
                code::CORE_ADMISSION_LOADER_POLICY | code::CORE_ADMISSION_UNAVAILABLE => {
                    &["helper", "coreAdmission", "unavailable"]
                }
                _ => return None,
            };
            return Some(Notice {
                category: "proxyError",
                body_path,
            });
        }
    };
    Some(Notice::category(category))
}

pub(super) fn post_notice(
    runtime: &AppRuntime,
    executor: &tokio::runtime::Handle,
    notice: Notice,
    current: impl FnOnce() -> bool + Send + 'static,
) {
    post(runtime, executor, move |lang| {
        current().then(|| notice.translated(lang)).flatten()
    });
}

pub(super) fn post(
    runtime: &AppRuntime,
    executor: &tokio::runtime::Handle,
    contents: impl FnOnce(Lang) -> Option<(String, String)> + Send + 'static,
) {
    let config = Arc::downgrade(&runtime.config);
    drop(executor.spawn_blocking(move || {
        let Some(config) = config.upgrade() else {
            return;
        };
        if !config.with_current(enabled).unwrap_or(false) {
            return;
        }
        let lang = i18n::config_lang(Some(&config));
        let Some((title, body)) =
            contents(lang).filter(|(title, body)| !title.is_empty() && !body.is_empty())
        else {
            return;
        };
        if let Err(error) = show(&title, &body) {
            log::warn!("System notification unavailable: {error}");
        }
    }));
}

fn enabled(saved: &serde_json::Value) -> bool {
    saved["desktopNotifications"].as_bool().unwrap_or(true)
}

#[cfg(target_os = "linux")]
fn show(title: &str, body: &str) -> Result<(), String> {
    crate::slint_extras::tray::send_linux_notification(title, body)
}

#[cfg(target_os = "macos")]
fn show(title: &str, body: &str) -> Result<(), String> {
    // The native backend permits setting the sender exactly once per process.
    static IDENTITY: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    IDENTITY
        .get_or_init(|| {
            mac_notification_sys::set_application(crate::desktop_instance::PRODUCT_ID)
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    mac_notification_sys::Notification::new()
        .title(title)
        .message(body)
        .asynchronous(true)
        .send()
        .map(drop)
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "windows")]
fn show(title: &str, body: &str) -> windows::core::Result<()> {
    use std::path::Path;
    use windows::{
        core::{h, HSTRING},
        Data::Xml::Dom::XmlDocument,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
    };

    // Installed Start menu entries carry Polaris's AUMID. Preserve the
    // Windows PowerShell identity for unregistered local Cargo executables.
    const LOCAL_APP_ID: &str =
        r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";
    let executable = std::env::current_exe()?;
    let app_id = if executable.parent().is_some_and(|directory| {
        !["debug", "release"]
            .iter()
            .any(|profile| directory.ends_with(Path::new("target").join(*profile)))
    }) {
        crate::desktop_instance::PRODUCT_ID
    } else {
        LOCAL_APP_ID
    };
    let binding = if windows_version::OsVersion::current().major > 6 {
        "ToastGeneric"
    } else {
        "ToastText04"
    };

    let xml = XmlDocument::new()?;
    xml.LoadXml(&HSTRING::from(format!(
        r#"<toast duration="short"><visual><binding template="{binding}"><text id="1"/><text id="2"/><text id="3"/></binding></visual><audio silent="true"/></toast>"#
    )))?;
    let text = xml.GetElementsByTagName(h!("text"))?;
    text.Item(0)?.SetInnerText(&HSTRING::from(title))?;
    text.Item(2)?.SetInnerText(&HSTRING::from(body))?;
    let toast = ToastNotification::CreateToastNotification(&xml)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))?.Show(&toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_start_feedback_owner_suppresses_its_second_report() {
        for event in [
            code::OUTBOUND_INTERFACE_UNAVAILABLE,
            code::TUN_ROUTE_NOT_CAPTURED,
            code::TUN_ADAPTER_MISSING,
            code::HELPER_NOT_INSTALLED,
            code::ROOT_ORPHAN_BLOCKED,
            code::CORE_NOT_EXECUTABLE,
            code::CORE_BUNDLE_MISMATCH,
            code::HELPER_CORE_OCCUPIED,
            code::HELPER_CORE_ABSENT,
            code::HELPER_CORE_INVALID,
            code::HELPER_CORE_MISMATCH,
            code::HELPER_CORE_REGISTRATION_UNAVAILABLE,
            code::HELPER_UPGRADE_REQUIRED,
            code::HELPER_USER_REGISTRATION_FAILED,
            code::CORE_ADMISSION_EXACT_OBJECT,
            code::CORE_ADMISSION_UNSUPPORTED_CAPABILITY,
            code::CORE_ADMISSION_LOADER_POLICY,
            code::CORE_ADMISSION_BUSY,
            code::CORE_ADMISSION_UNAVAILABLE,
        ] {
            assert!(proxy_notice(event, false, false).is_some(), "{event}");
            assert!(proxy_notice(event, false, true).is_none(), "{event}");
        }
        assert!(proxy_notice(code::SYSTEM_DNS_TAKEOVER_FAILED, true, false).is_some());
        assert!(proxy_notice(code::SYSTEM_DNS_TAKEOVER_FAILED, true, true).is_none());
        assert!(proxy_notice(code::SYSTEM_DNS_TAKEOVER_FAILED, false, true).is_some());

        for event in [
            code::PROCESS_EXITED,
            code::AUTO_RESTART_FAILED,
            code::SYSTEM_PROXY_FAILED,
            code::EXIT_MISMATCH,
            code::RULE_RESOURCES_MISSING,
        ] {
            assert!(proxy_notice(event, false, true).is_some(), "{event}");
        }
        for event in [
            code::HELPER_GATE_ABORTED,
            code::STARTUP_FAILED,
            code::VPN_PERMISSION_DENIED,
            code::RUNTIME_APPLY_REJECTED,
            "UNRECOGNIZED_CODE",
        ] {
            assert!(proxy_notice(event, false, false).is_none(), "{event}");
        }
    }

    #[test]
    fn preference_matches_the_existing_default_and_opt_out() {
        assert!(enabled(&serde_json::json!({})));
        assert!(enabled(&serde_json::json!({"desktopNotifications": true})));
        assert!(!enabled(
            &serde_json::json!({"desktopNotifications": false})
        ));
    }
}
