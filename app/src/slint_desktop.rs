//! Desktop views borrow one runtime and its statistics lease.
use polaris_config_engine::user_config::dns_constants::{is_block_selection, is_direct_selection};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use crate::{
    runtime::{stats::DesktopStatsLease, AppRuntime},
    ui_read::{desktop_core::DesktopCoreRead, UiReadDispatch},
};

mod nodes;
mod observation;
pub mod projection;
#[cfg(test)]
mod tests;

use crate::runtime::config::ConfigPublicationRead;
use nodes::{SlintSavedExitCursor, SlintSavedExitRead};
use observation::{project_current_home_snapshot, DesktopStatusReceipt};
use observation::{
    SlintExitLabel, SlintHomeObservation, SlintHomeSnapshot, SlintRateObservation,
    SlintStoppedFault,
};

use crate::ui_read::pending::{SlintPendingCursor, SlintPendingRead, SlintPendingSnapshot};

/// Process-owned runtime; windows only borrow by cloning this handle and
/// independently holding a status attachment.
#[derive(Clone)]
pub struct SlintDesktopHost(Arc<DesktopRuntime>);

struct DesktopRuntime {
    runtime: Arc<AppRuntime>,
    pending_selection: Mutex<Option<SlintPendingSnapshot>>,
}

fn resolve_exit(
    actual: Option<&str>,
    lookup: impl FnOnce(&str) -> Option<String>,
) -> SlintExitLabel {
    if is_direct_selection(actual) {
        SlintExitLabel::Direct
    } else if is_block_selection(actual) {
        SlintExitLabel::Blocked
    } else if let Some(name) = actual
        .and_then(lookup)
        .filter(|name| !name.trim().is_empty())
    {
        SlintExitLabel::Named(name)
    } else {
        SlintExitLabel::Unknown
    }
}

impl SlintDesktopHost {
    pub(crate) fn installed(runtime: Arc<AppRuntime>) -> Self {
        Self(Arc::new(DesktopRuntime {
            runtime,
            pending_selection: Mutex::default(),
        }))
    }

    /// Read the explicit saved caption for the existing stopped Home card.
    /// No new polling, store load, or access to staged edits.
    pub fn read_saved_home_exit_if_changed(
        &self,
        cursor: &mut SlintSavedExitCursor,
    ) -> SlintSavedExitRead {
        let config = self.0.runtime.config();
        if config.has_staged_pending() {
            *cursor = SlintSavedExitCursor::default();
            return SlintSavedExitRead::Unavailable;
        }
        let read = config.observe_published_projection(&mut cursor.0, nodes::saved_home_exit);
        if config.has_staged_pending() {
            *cursor = SlintSavedExitCursor::default();
            return SlintSavedExitRead::Unavailable;
        }
        match read {
            ConfigPublicationRead::Unavailable => SlintSavedExitRead::Unavailable,
            ConfigPublicationRead::Unchanged => SlintSavedExitRead::Unchanged,
            ConfigPublicationRead::Snapshot { value, .. } => SlintSavedExitRead::Snapshot(value),
        }
    }

    /// The mounted Home keeps the weak scope until render, when a same-Core
    /// API rebind must hide just the old exit, not rates or Core status.
    pub async fn home_snapshot_with_exit_scope(
        &self,
    ) -> (
        SlintHomeSnapshot,
        Option<impl Fn() -> bool + Send + Sync + 'static>,
    ) {
        let owner = UiReadDispatch::from_owner(&self.0.runtime);
        let proxy = self.0.runtime.proxy();
        let receipt = owner.published_desktop_home_status().await;
        let status = receipt.data.as_ref().filter(|_| receipt.success);
        let confirmed = status
            .filter(|status| status.running && !status.starting && !status.lifecycle_busy)
            .and_then(|status| proxy.published_native_home_exit(status.main_generation));
        let status = status.map(|status| {
            let core = DesktopCoreRead::from_status(status);
            DesktopStatusReceipt {
                running: core.running,
                starting: core.starting,
                busy: status.lifecycle_busy,
                network_offline: status.network_offline,
                generation: status.main_generation,
                pid: status.pid,
                started_at: status.start_time,
                actual_exit: confirmed.as_ref().map(|(id, _)| id.as_str()),
                error_code: core.error_code,
                terminal_fault_generation: status.terminal_fault_generation,
            }
        });
        let mut snapshot = project_current_home_snapshot(
            status,
            || proxy.core_generation(),
            |actual| self.exit_label_for_runtime_id(Some(actual)),
        );
        let scope = confirmed
            .and_then(|(_, epoch)| epoch)
            .map(|epoch| move || epoch.upgrade().is_some_and(|epoch| !epoch.is_closed()));
        if scope.as_ref().is_some_and(|is_current| !is_current()) {
            snapshot.discard_runtime_exit();
        }
        (snapshot, scope)
    }

    /// Existing atomic lifecycle stamp for the window's final cached-Home check.
    /// This is not a status read and cannot attest a newer Core as running.
    #[must_use]
    pub fn home_core_generation(&self) -> u64 {
        self.0.runtime.proxy().core_generation()
    }

    /// Read the monotonic clock used by desktop traffic receipts. The UI
    /// uses this only to age its current view, never to synthesize samples.
    #[must_use]
    pub fn home_traffic_now_ms() -> u64 {
        crate::runtime::proxy::mono_now_ms()
    }

    fn exit_label_for_runtime_id(&self, actual: Option<&str>) -> SlintExitLabel {
        resolve_exit(actual, |id| {
            self.0
                .runtime
                .config()
                .with_current(|config| {
                    config["servers"]
                        .as_array()?
                        .iter()
                        .find(|server| server["id"].as_str() == Some(id))
                        .and_then(|server| server["name"].as_str())
                        .map(str::to_owned)
                })
                .ok()
                .flatten()
        })
    }

    /// The handle must come from the process-owned Tokio runtime, not a window.
    ///
    /// # Errors
    /// Fails if the primary window already holds the lease. Dashboard has its own.
    pub fn attach_stats(
        &self,
        executor: &tokio::runtime::Handle,
    ) -> Result<SlintStatusView, String> {
        self.0
            .runtime
            .stats
            .attach_desktop_stats(
                executor,
                self.0.runtime.proxy.clone(),
                self.0.runtime.config.clone(),
            )
            .map(|lease| SlintStatusView {
                lease,
                host: self.clone(),
            })
    }
}

impl SlintDesktopHost {
    /// Compare only after a real config, lifecycle, or pending publication
    /// change. Calling from the existing Home pass never schedules a second
    /// poll and unchanged stamps never recalculate node fingerprints.
    pub fn read_pending_if_changed(&self, cursor: &mut SlintPendingCursor) -> SlintPendingRead {
        let read = UiReadDispatch::from_owner(&self.0.runtime).pending_banner_if_changed(cursor);
        if !matches!(&read, SlintPendingRead::Unchanged) {
            if let Ok(mut current) = self.0.pending_selection.lock() {
                *current = match &read {
                    SlintPendingRead::Snapshot(snapshot) => Some(snapshot.clone()),
                    _ => None,
                };
            }
        }
        read
    }

    pub(crate) fn pending_selection_nodes(&self) -> Option<Arc<HashSet<String>>> {
        self.0
            .pending_selection
            .lock()
            .ok()?
            .as_ref()?
            .selection_nodes(&self.0.runtime)
    }
}

/// The only per-window owner. Dropping it detaches the stream, never the Core.
pub struct SlintStatusView {
    lease: DesktopStatsLease,
    // Detach the status worker before relinquishing its workspace borrow.
    host: SlintDesktopHost,
}

impl SlintStatusView {
    pub(crate) fn other_visible(&self) -> bool {
        self.lease.other_visible()
    }

    pub fn set_visible(&self, visible: bool) {
        self.lease.set_visible(visible);
    }

    /// The window owner must sample its own visibility on the UI thread.
    /// This shares the shipped desktop relay policy without polling the window.
    pub fn window_consumes_status(visible: bool, read_minimized: impl FnOnce() -> bool) -> bool {
        match crate::runtime::stats::main_window_status_visibility(visible, || {
            Ok::<_, std::convert::Infallible>(read_minimized())
        }) {
            Ok(visible) => visible,
            Err(never) => match never {},
        }
    }

    /// Only the measured rate projection consumed by this UI.
    pub fn take_rate_observation(&self) -> Option<SlintRateObservation> {
        self.lease
            .take_rate_observation(|| self.host.0.runtime.proxy().core_generation())
    }
}
