//! Shared UI read contracts. The iOS status read coordinates existing VPN
//! adoption through the managed owner. Host effects and the window event loop
//! remain with the caller; this code never starts a Core.

mod system_proxy;
mod version_display;

#[cfg(any(target_os = "ios", test))]
use polaris_application_ui::window_theme::SavedWindowTheme;
use polaris_unlock::{detector::unix_millis, UnlockSnapshot};
use serde_json::Value;

#[cfg(desktop)]
pub(crate) mod desktop_core;

#[cfg(all(desktop, feature = "slint-desktop-host"))]
pub(crate) mod pending;

#[cfg(target_os = "android")]
pub(crate) mod android_system_start;

use crate::commands::config::{apply_frontend_view, run_startup_maintenance_once};
use crate::response::ApiResponse;
use crate::runtime::{
    proxy::{PendingChangesSummary, ProxyRuntime, ProxyStatus},
    AppRuntime,
};

/// UI queries borrow one already-published application runtime. They cannot
/// supply config and proxy from different profiles or create a second owner.
/// This keeps existing query preparation, not a new privilege boundary:
/// configuration runs startup maintenance and status may refresh observations.
pub(crate) struct UiReadDispatch<'a> {
    owner: &'a AppRuntime,
}

impl<'a> UiReadDispatch<'a> {
    pub(crate) fn from_owner(owner: &'a AppRuntime) -> Self {
        Self { owner }
    }

    /// First-window preference only. System theme comes from the UIKit scene
    /// once it exists; this read never asks another renderer or window.
    #[cfg(target_os = "ios")]
    pub(crate) fn ios_startup_window_theme(&self) -> SavedWindowTheme {
        self.owner
            .config()
            .with_current(project_ios_startup_window_theme)
            .unwrap_or(SavedWindowTheme::System)
    }

    /// Retain the known startup maintenance and exactly the existing config view.
    pub(crate) fn config_snapshot(&self) -> ApiResponse<Value> {
        let config = self.owner.config();
        if let Err(error) = run_startup_maintenance_once(config) {
            return ApiResponse::err_with_code(error, "CONFIG_SECURITY_MAINTENANCE_FAILED");
        }
        match self.with_loaded_config(|mut cfg| {
            apply_frontend_view(&mut cfg);
            cfg
        }) {
            Ok(cfg) => ApiResponse::ok(cfg),
            Err(error) => ApiResponse::err(format!("{error}")),
        }
    }

    /// Read one validated publication from this owner. The canonical store may
    /// initialize a missing document or persist a migration under its writer.
    /// Legacy repair is a separate admission step, not a projection effect.
    pub(crate) fn with_loaded_config<T>(
        &self,
        project: impl FnOnce(Value) -> T,
    ) -> Result<T, polaris_store::StoreError> {
        self.owner.config().load_full().map(project)
    }

    /// Existing network-detection hydration only. The unlock owner controls
    /// outlet invalidation and TTL; this read never runs a detector or
    /// refreshes Core status. The consumer still owns event/response ordering.
    pub(crate) fn network_detection_snapshot(&self) -> Option<UnlockSnapshot> {
        let proxy = self.owner.proxy();
        let status = proxy.status();
        read_still_current_detection(
            status.running.then_some(status.main_generation),
            || proxy.core_generation(),
            || self.owner.unlock().epoch(),
            || self.owner.unlock().peek(unix_millis()),
        )
    }

    /// Existing product pending-details query, including the revert preview.
    /// The native banner uses the narrower projection in `pending` instead.
    pub(crate) fn pending_summary(&self) -> ApiResponse<PendingChangesSummary> {
        ApiResponse::ok(self.owner.proxy().pending_changes())
    }

    /// Reuse one published desktop status; the runtime-owned groups relay
    /// already owns native observation and no presentation reader refreshes it here.
    #[cfg(all(desktop, feature = "slint-desktop-host"))]
    pub(crate) async fn published_desktop_home_status(&self) -> ApiResponse<ProxyStatus> {
        let proxy = self.owner.proxy();
        let mut response = proxy_status_response(proxy);
        for _ in 0..50 {
            if response.code.as_deref() != Some("PROXY_STATUS_WRITER_BUSY") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            response = proxy_status_response(proxy);
        }
        response
    }

    /// The existing iOS App-owner read, including system VPN adoption and
    /// observed-session publication. A renderer must borrow this managed owner;
    /// it must not run an independent status loop or construct a Runtime.
    #[cfg(target_os = "ios")]
    pub(crate) async fn ios_runtime_snapshot(
        &self,
        on_observed_ready: impl FnOnce(u64),
    ) -> ApiResponse<ProxyStatus> {
        use crate::runtime::proxy::{code, IosSystemVpnPhase};

        self.owner.proxy.retire_replaced_ios_session().await;
        let mut ios_system_vpn = self.owner.proxy().ios_system_vpn_phase().await;
        if matches!(ios_system_vpn, Some((_, Ok(IosSystemVpnPhase::Ready))))
            && self.owner.proxy.adopt_system_core().await
        {
            ios_system_vpn = None;
        }
        // Reuse the shared snapshot after the app-owner iOS adoption path.
        let mut response = self.runtime_snapshot().await;
        if let Some(((_, phase), status)) =
            ios_system_vpn
                .zip(response.data.as_mut())
                .filter(|((generation, _), status)| {
                    !status.running
                        && !status.starting
                        && *generation == status.main_generation
                        && *generation == self.owner.proxy().core_generation()
                })
        {
            match phase {
                Ok(phase) => {
                    if matches!(phase, IosSystemVpnPhase::Ready) {
                        status.ios_measurement = self
                            .owner
                            .proxy()
                            .ios_measurement_status(status.main_generation);
                        on_observed_ready(status.main_generation);
                    }
                    status.ios_system_vpn = Some(phase);
                }
                Err(error) => {
                    if error.code != Some(code::IOS_STOP_CLEANUP_FAILED) {
                        status.ios_system_vpn = Some(IosSystemVpnPhase::Unavailable);
                    }
                    status.error = Some(error.message);
                    status.error_code = error.code.map(str::to_owned);
                }
            }
        }
        response
    }

    /// Preserve the saved-context and writer-fence behaviour of the original UI.
    pub(crate) async fn runtime_snapshot(&self) -> ApiResponse<ProxyStatus> {
        let config = self.owner.config();
        let proxy = self.owner.proxy();
        proxy.refresh_native_auto_observation().await;
        let _ = config.with_current(|_| ());
        let mut response = proxy_status_response(proxy);
        for _ in 0..50 {
            if response.code.as_deref() != Some("PROXY_STATUS_WRITER_BUSY") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            response = proxy_status_response(proxy);
        }
        response
    }
}

/// Retain the existing iOS saved-value rules without resolving system color.
#[cfg(any(target_os = "ios", test))]
fn project_ios_startup_window_theme(config: &Value) -> SavedWindowTheme {
    let saved = config.get("uiTheme").and_then(Value::as_str);
    SavedWindowTheme::from_saved_trimmed(saved)
}

/// Keep the owner's cache result only if this read witnessed no Core or
/// detector invalidation. Neither stamp grants provenance to a cached result;
/// the existing detector writer and consumer session checks remain authoritative.
fn read_still_current_detection<T>(
    running_generation: Option<u64>,
    core_generation: impl Fn() -> u64,
    detector_epoch: impl Fn() -> u64,
    peek: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let generation = running_generation?;
    let epoch = detector_epoch();
    if core_generation() != generation {
        return None;
    }
    let snapshot = peek()?;
    (detector_epoch() == epoch && core_generation() == generation).then_some(snapshot)
}

pub(crate) fn proxy_status_response(proxy: &ProxyRuntime) -> ApiResponse<ProxyStatus> {
    match proxy.status_with_owned_stop_context() {
        Ok(status) => ApiResponse::ok(status),
        Err(error) => ApiResponse::err_with_code(error.to_string(), error.code()),
    }
}

#[cfg(test)]
mod tests {
    use super::{project_ios_startup_window_theme, read_still_current_detection, SavedWindowTheme};
    use std::cell::Cell;

    #[test]
    fn ios_first_window_projects_only_the_existing_mobile_theme_vocabulary() {
        use serde_json::json;
        for (value, expected) in [
            (json!({}), SavedWindowTheme::System),
            (json!({"uiTheme":null}), SavedWindowTheme::System),
            (json!({"uiTheme":42}), SavedWindowTheme::System),
            (json!({"uiTheme":" dark "}), SavedWindowTheme::Dark),
            (json!({"uiTheme":"light"}), SavedWindowTheme::Light),
            (
                json!({"uiTheme":"system","unrelated":true}),
                SavedWindowTheme::System,
            ),
            (json!({"uiTheme":" Dark "}), SavedWindowTheme::System),
        ] {
            assert_eq!(project_ios_startup_window_theme(&value), expected);
        }
    }

    #[test]
    fn detection_hydration_keeps_exact_owner_snapshot_or_missing() {
        let snapshot = ("observed terminal result", 73_u64);
        assert_eq!(
            read_still_current_detection(Some(8), || 8, || 3, || Some(&snapshot)),
            Some(&snapshot),
        );
        assert_eq!(
            read_still_current_detection::<u8>(Some(8), || 8, || 3, || None),
            None,
        );
    }

    #[test]
    fn stopped_or_already_replaced_status_never_reads_detection_cache() {
        assert_eq!(
            read_still_current_detection::<()>(
                None,
                || panic!("no running receipt"),
                || panic!("no running receipt"),
                || panic!("no running receipt"),
            ),
            None,
        );
        assert_eq!(
            read_still_current_detection::<()>(
                Some(8),
                || 9,
                || 3,
                || panic!("stale running receipt cannot read the cache"),
            ),
            None,
        );
    }

    #[test]
    fn detection_barrier_rejects_core_or_detector_change_during_cache_read() {
        for (next_generation, next_epoch) in [(9, 3), (8, 4), (9, 4)] {
            let generation = Cell::new(8);
            let epoch = Cell::new(3);
            let result = read_still_current_detection(
                Some(8),
                || generation.get(),
                || epoch.get(),
                || {
                    let cloned = "old cache receipt";
                    generation.set(next_generation);
                    epoch.set(next_epoch);
                    Some(cloned)
                },
            );
            assert_eq!(result, None);
            assert_eq!(
                read_still_current_detection(
                    Some(next_generation),
                    || generation.get(),
                    || epoch.get(),
                    || Some("subsequent authoritative cache read"),
                ),
                Some("subsequent authoritative cache read"),
            );
        }
    }
}
