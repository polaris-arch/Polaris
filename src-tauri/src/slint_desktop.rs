//! First Slint migration boundary. Reuses existing runtime/data owners, not
//! their WebView. Currently restricted to a new empty proof profile. The
//! production profile/launcher/upgrade wiring has its own acceptance gate.
use polaris_config_engine::user_config::dns_constants::{is_block_selection, is_direct_selection};
use serde_json::Value;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use crate::{
    runtime::{stats::DesktopStatsLease, AppRuntime},
    ui_read::{config_snapshot, runtime_snapshot},
};

mod cold_check;
mod observation;
mod pending;

use observation::{project_home_snapshot, DesktopStatusReceipt};
pub use observation::{
    SlintDesktopRun, SlintExitLabel, SlintHomeObservation, SlintHomeSnapshot, SlintRateObservation,
};

use pending::PendingStamp;
pub use pending::{SlintPendingCursor, SlintPendingRead, SlintPendingSnapshot, SlintPendingView};

pub use crate::runtime::proxy::{PendingRestartExpectation, PendingRestartState};

#[doc(hidden)]
pub use cold_check::verify_cold_wiring;

static STARTED: Mutex<bool> = Mutex::new(false);

/// Process-owned runtime; windows only borrow by cloning this handle and
/// independently holding a status attachment.
#[derive(Clone)]
pub struct SlintDesktopHost(Arc<AppRuntime>);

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

/// Derived from the same saved keys and language resolver as the Tauri UI.
pub struct SlintAppearance {
    pub language: &'static str,
    pub dark_override: Option<bool>,
}

impl SlintDesktopHost {
    /// Accepts only a fresh test-owned directory. Existing installations,
    /// imports and privileged service custody are deliberately out of scope.
    ///
    /// # Errors
    /// Fails on duplicate process ownership or a nonempty/noncanonical path.
    pub fn isolated(profile: &Path) -> Result<Self, String> {
        let mut started = STARTED
            .lock()
            .map_err(|_| "desktop owner lock unavailable".to_string())?;
        if *started {
            return Err("desktop runtime already initialized".into());
        }
        if !profile.is_absolute()
            || profile.canonicalize().map_err(|error| error.to_string())? != profile
            || profile
                .read_dir()
                .map_err(|error| error.to_string())?
                .next()
                .is_some()
        {
            return Err("desktop proof requires a fresh absolute profile".into());
        }
        let runtime = Arc::new(AppRuntime::new(profile.to_path_buf())?);
        *started = true;
        Ok(Self(runtime))
    }

    /// Serialize the same rendering view as the original host.
    ///
    /// # Errors
    /// Returns a serialization failure if the receipt cannot be represented.
    pub fn config(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(config_snapshot(self.0.config()))
    }

    /// Resolve appearance after the startup configuration has been read.
    ///
    /// # Errors
    /// Returns the same configuration store read failure as the original host.
    pub fn appearance(&self) -> Result<SlintAppearance, String> {
        let (choice, dark_override) = self
            .0
            .config()
            .with_current(|config| {
                let choice = config
                    .get("language")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let dark = match config.get("uiTheme").and_then(Value::as_str) {
                    Some("dark") => Some(true),
                    Some("light") => Some(false),
                    _ => None,
                };
                (choice, dark)
            })
            .map_err(|error| error.to_string())?;
        Ok(SlintAppearance {
            language: crate::i18n::resolve_host_language(&choice).code(),
            dark_override,
        })
    }

    /// Source of truth includes PID, startup time and main generation on
    /// desktop. Busy or failed reads remain explicit failure receipts.
    ///
    /// # Errors
    /// Returns a serialization failure if the receipt cannot be represented.
    pub async fn status(&self) -> Result<Value, serde_json::Error> {
        serde_json::to_value(runtime_snapshot(self.0.config(), self.0.proxy()).await)
    }

    /// Read directly from the existing runtime, without a JSON IPC roundtrip.
    /// Read failures and incomplete running identities never become "Stopped".
    pub async fn home_observation(&self) -> SlintHomeObservation {
        self.home_snapshot().await.core
    }

    /// Read the Core and confirmed default-path hint from one authoritative
    /// status receipt. This does not perform a network probe or subscribe.
    pub async fn home_snapshot(&self) -> SlintHomeSnapshot {
        let receipt = runtime_snapshot(self.0.config(), self.0.proxy()).await;
        let status = receipt
            .data
            .as_ref()
            .filter(|_| receipt.success)
            .map(|status| DesktopStatusReceipt {
                running: status.running,
                starting: status.starting,
                busy: status.lifecycle_busy,
                network_offline: status.network_offline,
                generation: status.main_generation,
                pid: status.pid,
                started_at: status.start_time,
                actual_exit: status.actual_server_id.as_deref(),
            });
        project_home_snapshot(status, |actual| {
            self.exit_label_for_runtime_id(Some(actual))
        })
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
        self.0.proxy().observe_pending_restart(expected)
    }

    /// Read-only count of Status viewers for the native smoke and diagnostics.
    #[must_use]
    pub fn status_viewers(&self) -> usize {
        self.0.stats.slint_viewer_count()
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
            .stats
            .attach_desktop_stats(executor, self.0.proxy.clone(), self.0.config.clone())
            .map(SlintStatusView)
    }
}

impl SlintDesktopHost {
    /// Compare only after a real config, lifecycle, or pending publication
    /// change. Calling from the existing Home pass never schedules a second
    /// poll and unchanged stamps never recalculate node fingerprints.
    pub fn read_pending_if_changed(&self, cursor: &mut SlintPendingCursor) -> SlintPendingRead {
        let proxy = self.0.proxy();
        let config = self.0.config();
        cursor.read(
            || PendingStamp {
                runtime_generation: proxy.core_generation(),
                saved_revision: config.saved_revision(),
                publication: proxy.slint_pending_publication(),
                running: proxy.core_running(),
                busy: proxy.core_lifecycle_busy(),
            },
            || {
                let summary = proxy.slint_pending_changes();
                SlintPendingView::from_facts(
                    summary.added.len(),
                    summary.modified.len(),
                    summary.removed.len(),
                    summary.restart_deferred,
                    summary.pending_apply,
                    !summary.native_retirements.is_empty(),
                )
            },
        )
    }
}

/// The only per-window owner. Dropping it detaches the stream, never the Core.
pub struct SlintStatusView(DesktopStatsLease);

impl SlintStatusView {
    pub fn set_visible(&self, visible: bool) {
        self.0.set_visible(visible);
    }

    /// Only the measured rate projection consumed by this UI.
    pub fn take_rate_observation(&self) -> Option<SlintRateObservation> {
        self.0.take_rate_observation()
    }

    /// # Errors
    /// Returns a serialization failure for the most recent frame, if any.
    pub fn take_latest(&self) -> Result<Option<Value>, serde_json::Error> {
        self.0.take_latest()
    }
}
