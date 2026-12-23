//! First Slint migration boundary. Reuses existing runtime/data owners, not
//! their WebView. Currently restricted to a new empty proof profile. The
//! production profile/launcher/upgrade wiring has its own acceptance gate.
use polaris_config_engine::user_config::dns_constants::{is_block_selection, is_direct_selection};
use serde_json::Value;
use std::{path::Path, sync::Arc};

use crate::{
    desktop_profile_transfer::StagingDesktopWorkspace,
    desktop_runtime_init,
    runtime::{stats::DesktopStatsLease, AppRuntime},
    ui_read::{desktop_core::DesktopCoreRead, UiReadDispatch},
};

mod appearance;
mod cold_check;
mod nodes;
mod observation;

use observation::{project_current_home_snapshot, DesktopStatusReceipt};
use crate::runtime::config::ConfigPublicationRead;
pub use crate::startup::desktop_cli_version_line;
pub use polaris_application_ui::window_theme::SavedWindowTheme as SlintTheme;
pub use appearance::SlintAppearance;
pub use crate::i18n::Lang as SlintLocale;
pub use nodes::{
    SlintSavedExitCursor, SlintSavedExitRead,
    SlintNodeSubscription, SlintSavedNode, SlintSavedNodes, SlintSavedNodesCursor,
    SlintSavedNodesRead,
};
pub use observation::{
    SlintDesktopRun, SlintExitLabel, SlintHomeObservation, SlintHomeSnapshot, SlintRateObservation,
    SlintRuntimeNodeSelection, SlintStoppedFault,
};

pub use crate::ui_read::pending::{
    SlintPendingCursor, SlintPendingRead, SlintPendingSnapshot, SlintPendingView,
};

pub use crate::runtime::proxy::{PendingRestartExpectation, PendingRestartState};

#[doc(hidden)]
pub use cold_check::verify_cold_wiring;

/// Process-owned runtime; windows only borrow by cloning this handle and
/// independently holding a status attachment.
#[derive(Clone)]
pub struct SlintDesktopHost(Arc<IsolatedDesktopRuntime>);

struct IsolatedDesktopRuntime {
    runtime: AppRuntime,
    // Keep the generated workspace alive through every window/poller borrow.
    // Rust drops the runtime field before the temporary-directory owner.
    _profile: tempfile::TempDir,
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
    /// Creates the temporary directory itself; there is no caller-provided
    /// profile, production import, or privileged service custody in staging.
    /// A staged single-instance entry calls this only after acquiring its lease.
    ///
    /// # Errors
    /// Fails on duplicate process ownership or a nonempty/noncanonical path.
    pub fn isolated() -> Result<Self, String> {
        let desktop_runtime_permit = desktop_runtime_init::claim()?;
        let profile = tempfile::Builder::new()
            .prefix("polaris-slint-native-")
            .tempdir()
            .map_err(|error| error.to_string())?;
        let root = profile
            .path()
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let workspace = StagingDesktopWorkspace::admit_fresh_staging(root)
            .map_err(|error| error.to_string())?;
        let runtime = workspace.start_runtime(AppRuntime::new)?;
        let owner = Self(Arc::new(IsolatedDesktopRuntime {
            runtime,
            _profile: profile,
        }));
        Ok(desktop_runtime_permit.publish(owner))
    }

    /// Observe the actual runtime root without granting any profile ingress.
    #[doc(hidden)]
    #[must_use]
    pub fn isolated_profile_path(&self) -> &Path {
        self.0.runtime.config().dir()
    }

    /// Prepare the first window from this host's admitted temporary profile.
    /// The store may initialize that private document; this path does not
    /// borrow product maintenance, disclose configuration, or grant UI writes.
    ///
    /// # Errors
    /// Returns a configuration store error without guessing an appearance.
    pub fn prepare_isolated_appearance(&self) -> Result<SlintAppearance, String> {
        UiReadDispatch::from_owner(&self.0.runtime)
            .with_loaded_config(|saved| appearance::SavedAppearance::read(&saved))
            .map(appearance::SavedAppearance::resolve)
            .map_err(|error| error.to_string())
    }

    /// Resolve appearance after the startup configuration has been read.
    ///
    /// # Errors
    /// Returns the same configuration store read failure as the original host.
    pub fn appearance(&self) -> Result<SlintAppearance, String> {
        self.0
            .runtime
            .config()
            .with_current(appearance::SavedAppearance::read)
            .map(appearance::SavedAppearance::resolve)
            .map_err(|error| error.to_string())
    }

    /// The selected build's bundled Core identity. Does not run a probe,
    /// consult an installed Core, or touch update handoff state.
    #[must_use]
    pub fn bundled_core_version(&self) -> Option<&str> {
        let baseline = UiReadDispatch::from_owner(&self.0.runtime).bundled_core_display_version();
        (!baseline.is_empty() && baseline != "unknown").then_some(baseline)
    }

    /// Read only the saved Nodes publication when the active surface needs it.
    /// No extra subscription, disk startup, measurements, raw config, or
    /// assumption that database import order is the rendered sort order.
    pub fn read_saved_nodes_if_changed(
        &self,
        cursor: &mut SlintSavedNodesCursor,
    ) -> SlintSavedNodesRead {
        self.0
            .runtime
            .config()
            .observe_published_projection(&mut cursor.0, SlintSavedNodes::project)
            .into()
    }

    /// Read the explicit saved caption for the existing stopped Home card.
    /// Same published cache as Nodes, but only this narrow caption is
    /// projected. No new polling, store load, or access to staged edits.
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

    /// Source of truth includes PID, startup time and main generation on
    /// desktop. Busy or failed reads remain explicit failure receipts.
    ///
    /// # Errors
    /// Returns a serialization failure if the receipt cannot be represented.
    pub async fn status(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(
            UiReadDispatch::from_owner(&self.0.runtime)
                .runtime_snapshot()
                .await,
        )
    }

    /// Read directly from the existing runtime, without a JSON IPC roundtrip.
    /// Read failures and incomplete running identities never become "Stopped".
    pub async fn home_observation(&self) -> SlintHomeObservation {
        self.home_snapshot().await.core
    }

    /// Read the Core and confirmed default-path hint from one authoritative
    /// status receipt. This does not perform a network probe or subscribe.
    pub async fn home_snapshot(&self) -> SlintHomeSnapshot {
        self.home_snapshot_with_exit_scope().await.0
    }

    /// The mounted Home keeps the weak scope until render, when a same-Core
    /// API rebind must hide just the old exit, not rates or Core status.
    pub async fn home_snapshot_with_exit_scope(
        &self,
    ) -> (SlintHomeSnapshot, Option<impl Fn() -> bool + Send + Sync + 'static>) {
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
        let scope = confirmed.and_then(|(_, epoch)| epoch).map(|epoch| move || {
            epoch.upgrade().is_some_and(|epoch| !epoch.is_closed())
        });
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

    /// Observes the actual Runtime lifecycle for a previously scheduled Apply.
    /// This neither starts a Core nor performs Apply, confirmation, or retry.
    pub fn observe_pending_restart(
        &self,
        expected: &mut PendingRestartExpectation,
    ) -> PendingRestartState {
        self.0.runtime.proxy().observe_pending_restart(expected)
    }

    /// Read-only count of Status viewers for the native smoke and diagnostics.
    #[must_use]
    pub fn status_viewers(&self) -> usize {
        self.0.runtime.stats.slint_viewer_count()
    }

    /// The handle must come from the process-owned Tokio runtime, not a window.
    ///
    /// # Errors
    /// Fails if another status viewer already owns the relay.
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
        UiReadDispatch::from_owner(&self.0.runtime).pending_banner_if_changed(cursor)
    }
}

/// The only per-window owner. Dropping it detaches the stream, never the Core.
pub struct SlintStatusView {
    lease: DesktopStatsLease,
    // Detach the status worker before relinquishing its workspace borrow.
    host: SlintDesktopHost,
}

impl SlintStatusView {
    pub fn set_visible(&self, visible: bool) {
        self.lease.set_visible(visible);
    }

    /// Publish the existing window's Home-route visibility on its exact
    /// attachment. This grants no new data demand and never launches a worker.
    pub fn set_home_visible(&self, visible: bool) {
        self.lease.set_home_visible(visible);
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

    /// # Errors
    /// Returns a serialization failure for the most recent frame, if any.
    pub fn take_latest(&self) -> Result<Option<Value>, serde_json::Error> {
        self.lease.take_latest()
    }
}
