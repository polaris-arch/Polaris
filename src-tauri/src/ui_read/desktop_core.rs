//! Shared read-only desktop Core facts for the existing native system tray
//! and Slint status consumers. Each caller supplies its own already-read
//! authoritative status; projecting it never performs another runtime read.

use crate::runtime::proxy::ProxyStatus;
use crate::tray::{resolve_tray_state, TrayState};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TrayProxyAction {
    Start,
    Stop,
    Cancel,
}

/// A start in flight must stay cancelable, even if the icon is already Connected.
pub(crate) fn tray_proxy_action(running: bool, starting: bool) -> TrayProxyAction {
    if starting {
        TrayProxyAction::Cancel
    } else if running {
        TrayProxyAction::Stop
    } else {
        TrayProxyAction::Start
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DesktopCoreRead<'a> {
    pub(crate) running: bool,
    pub(crate) starting: bool,
    /// Only the owner's structured code, never diagnostic text.
    pub(crate) error_code: Option<&'a str>,
    #[cfg(test)]
    actual_exit: Option<&'a str>,
}

impl<'a> DesktopCoreRead<'a> {
    pub(crate) fn from_status(status: &'a ProxyStatus) -> Self {
        Self {
            running: status.running,
            starting: status.starting,
            error_code: status.error_code.as_deref(),
            #[cfg(test)]
            actual_exit: status.actual_server_id.as_deref(),
        }
    }

    /// Four states only: periodic icon reconciliation has no OS proxy
    /// observation and must not turn an unknown observation into degradation.
    pub(crate) fn tray_icon_state(self) -> TrayState {
        resolve_tray_state(self.running, self.starting, self.error_code.is_some())
    }

    pub(crate) fn tray_proxy_action(self) -> TrayProxyAction {
        tray_proxy_action(self.running, self.starting)
    }

    /// The saved selector is not proof of the live network exit.
    #[cfg(test)]
    pub(crate) fn confirmed_exit(self) -> Option<&'a str> {
        if self.running {
            self.actual_exit
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_tray_status_matches_the_web_four_state_precedence() {
        for (running, starting, error_code, expected) in [
            (true, true, Some("SYSTEM_PROXY_FAILED"), TrayState::Connected),
            (true, false, None, TrayState::Connected),
            (false, true, Some("STARTUP_FAILED"), TrayState::Connecting),
            (false, true, None, TrayState::Connecting),
            (false, false, Some("PROCESS_EXITED"), TrayState::Error),
            (false, false, None, TrayState::Idle),
        ] {
            let status = ProxyStatus {
                running,
                starting,
                error_code: error_code.map(str::to_owned),
                ..ProxyStatus::default()
            };
            assert_eq!(
                DesktopCoreRead::from_status(&status).tray_icon_state(),
                expected
            );
        }
    }

    #[test]
    fn live_tray_actions_prioritize_cancel_independently_of_icon_precedence() {
        for (running, starting, expected) in [
            (false, false, TrayProxyAction::Start),
            (true, false, TrayProxyAction::Stop),
            (false, true, TrayProxyAction::Cancel),
            (true, true, TrayProxyAction::Cancel),
        ] {
            let status = ProxyStatus {
                running,
                starting,
                ..ProxyStatus::default()
            };
            assert_eq!(
                DesktopCoreRead::from_status(&status).tray_proxy_action(),
                expected
            );
        }
    }

    #[test]
    fn installed_callers_project_their_existing_receipt_without_reading_again() {
        use crate::commands::guard_scan::{impl_method_body, top_level_fn_body};
        use crate::test_support::crate_code;

        let tray = crate_code("app_tray.rs");
        let icon = top_level_fn_body(&tray, "pub(crate) fn reconcile_tray_icon(");
        assert_eq!(icon.matches(".proxy().status()").count(), 1);
        assert!(icon.contains("DesktopCoreRead::from_status(&status).tray_icon_state()"));
        assert!(!icon.contains(".await") && !icon.contains("runtime_snapshot("));

        let actions = top_level_fn_body(&tray, "pub(crate) fn run_menu_action(");
        let action = actions
            .split_once("MenuAction::ToggleProxy =>")
            .unwrap()
            .1
            .split_once("MenuAction::Routing(mode) =>")
            .unwrap()
            .0;
        assert_eq!(action.matches(".proxy().status()").count(), 1);
        assert!(action.contains("DesktopCoreRead::from_status(&status).tray_proxy_action()"));
        assert!(action.contains("proxy_stop_unconditional"));

        let slint = crate_code("slint_desktop.rs");
        let home = impl_method_body(&slint, "    pub async fn home_snapshot_with_exit_scope(");
        assert_eq!(home.matches(".published_desktop_home_status()").count(), 1);
        assert!(home.contains(".filter(|_| receipt.success)"));
        assert!(home.contains("proxy.published_native_home_exit(status.main_generation)"));
        assert!(!home.contains("runtime_snapshot(") && !home.contains("selected_server_id"));

        let shared = crate_code("ui_read.rs");
        let passive = impl_method_body(&shared, "    pub(crate) async fn published_desktop_home_status(");
        assert!(passive.contains("proxy_status_response(proxy)"));
        assert!(!passive.contains("refresh_native_auto_observation("));
    }

    #[test]
    fn native_consumers_get_only_the_confirmed_runtime_exit_from_the_same_snapshot() {
        for (running, actual_exit, expected) in [
            (true, Some("runtime-exit"), Some("runtime-exit")),
            (true, None, None),
            (false, Some("old-exit"), None),
        ] {
            let status = ProxyStatus {
                running,
                actual_server_id: actual_exit.map(str::to_owned),
                ..ProxyStatus::default()
            };
            assert_eq!(
                DesktopCoreRead::from_status(&status).confirmed_exit(),
                expected
            );
        }
    }
}
