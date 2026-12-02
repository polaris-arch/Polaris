//! Read-only measurement authority for an already-running iOS PacketTunnel.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use std::time::Instant;

use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_singbox_grpc::{
    daemon::RuntimeIdentity, ClientError, ConnectionEventFrames, Endpoint, LogFrames,
    SingBoxApiClient, StatusFrames,
};
use serde_json::Value;
use tauri_plugin_polaris_ios::{ColdMeasurementStart, ObservedSessionReceipt, ReadySessionReceipt};

use super::super::{ProxyRuntime, ProxyStatus};
use super::{
    digest, ios_measurement_targets, select_local_http_proxy, ActionBinding, MainPrerequisiteError,
    NormalMainAction, ObservedIosReadAttempt, ReadyMainCore, ReadyMainTicket,
};

pub(in crate::runtime::proxy) enum IosReadyMain {
    Started(Box<ReadySessionReceipt>),
    Observed(Arc<ColdIosMeasurement>),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IosMeasurementStatus {
    pub(crate) server_id: Option<String>,
    pub(crate) epoch: String,
}

pub(crate) struct ColdIosMeasurement {
    generation: u64,
    session: ObservedSessionReceipt,
    saved: Weak<Value>,
    targets: Arc<BTreeMap<String, String>>,
    pub(super) client: Arc<SingBoxApiClient>,
    active: RuntimeIdentity,
    control_revision: u64,
    pub(super) binary_sha256: String,
    api_port: u16,
    probe_port: u16,
    pub(super) actual_id: String,
    pub(super) epoch: String,
    consumers_started: AtomicBool,
}

impl ColdIosMeasurement {
    pub(crate) fn with_current<T>(
        &self,
        proxy: &ProxyRuntime,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        proxy
            .with_observed_ios_read(self.generation, |current| {
                std::ptr::eq(current.as_ref(), self).then(commit)
            })
            .flatten()
    }

    pub(crate) fn is_current(&self, proxy: &ProxyRuntime) -> bool {
        self.with_current(proxy, || ()).is_some()
    }

    /// A lease can remain open while an unrelated saved-config writer has the
    /// commit lock. Every frame still needs the stronger current-proof check.
    pub(crate) fn is_observed_owner(&self, proxy: &ProxyRuntime) -> bool {
        proxy.core_generation() == self.generation
            && self.client.captured_transport_live()
            && self.saved.strong_count() != 0
            && proxy.ios_ready_session.read().ok().is_some_and(|slot| {
                slot.as_ref()
                    .filter(|owner| owner.stop_target.is_none() && owner.stopped.is_none())
                    .and_then(|owner| owner.measurement.as_deref())
                    .is_some_and(|current| std::ptr::eq(current, self))
            })
    }

    pub(crate) fn epoch(&self) -> &str {
        &self.epoch
    }

    pub(crate) fn api_port(&self) -> u16 {
        self.api_port
    }

    pub(crate) async fn open_status_stream(
        &self,
        interval_ns: i64,
    ) -> Result<StatusFrames, ClientError> {
        self.client.open_status_stream(interval_ns).await
    }

    pub(crate) async fn open_connection_event_frames(
        &self,
        interval_ns: i64,
    ) -> Result<ConnectionEventFrames, ClientError> {
        self.client.open_connection_event_frames(interval_ns).await
    }

    pub(crate) async fn open_log_stream(&self) -> Result<LogFrames, ClientError> {
        self.client.open_log_stream().await
    }

    pub(crate) fn logs_enabled(&self) -> bool {
        self.saved
            .upgrade()
            .is_some_and(|saved| !super::super::core_log::log_axes_from_config(&saved).1)
    }

    pub(crate) fn http_probe(&self) -> Option<super::LocalHttpProxy> {
        select_local_http_proxy(0, Some(self.probe_port), None)
    }

    fn belongs_to(
        &self,
        generation: u64,
        saved: &Value,
        observed: Option<&ObservedSessionReceipt>,
    ) -> bool {
        self.generation == generation
            && std::ptr::eq(self.saved.as_ptr(), saved)
            && self.client.captured_transport_live()
            && observed.is_some_and(|current| {
                current.session_id() == self.session.session_id()
                    && current.request_id() == self.session.request_id()
                    && current.config_digest() == self.session.config_digest()
                    && current.extension_generation() == self.session.extension_generation()
            })
    }
}

pub(in crate::runtime::proxy) fn ios_measurement_start_capture(
    saved: &Value,
    effective: &UserConfig,
    emitted: &polaris_config_engine::singbox::SingBoxConfig,
    api_port: u16,
    probe_port: u16,
) -> Option<ColdMeasurementStart> {
    let targets = ios_measurement_targets(effective, emitted, api_port, probe_port)?;
    Some(ColdMeasurementStart {
        saved_digest: digest(saved).ok()?,
        targets,
        api_port,
        probe_port,
    })
}

impl ProxyRuntime {
    pub(super) async fn acquire_ios_measurement(
        &self,
        generation: u64,
        mut binding: ActionBinding,
    ) -> Result<ReadyMainTicket, MainPrerequisiteError> {
        let unknown = || MainPrerequisiteError::ReadyUnknown;
        let saved = self.config.current_snapshot().map_err(|_| unknown())?;
        if binding.saved_digest != digest(&saved)? {
            return Err(MainPrerequisiteError::ConfigurationChanged);
        }
        let proof = self.capture_observed_ios_read(generation, &saved).await?;
        if binding.current_ios_exit {
            binding.target_ids = vec![proof.actual_id.clone()];
        }
        if binding.action == NormalMainAction::ManualSpeedTest
            && !matches!(binding.target_ids.as_slice(), [id] if id == &proof.actual_id && proof.targets.contains_key(id))
        {
            return Err(MainPrerequisiteError::TargetMissing);
        }
        let ticket = ReadyMainTicket {
            core: Arc::new(ReadyMainCore {
                generation,
                saved_digest: binding.saved_digest.clone(),
                emission_digest: proof.active.effective_digest.clone(),
                diagnostic_secret_keys: BTreeSet::new(),
                targets: Arc::clone(&proof.targets),
                status: ProxyStatus {
                    clash_api_port: proof.api_port,
                    ..ProxyStatus::default()
                },
                api_secret: crate::runtime::management_api::clash_api_secret_in(&saved),
                probe_ports: Vec::new(),
                local_http_proxy: select_local_http_proxy(0, Some(proof.probe_port), None),
                committed: AtomicBool::new(true),
                ios_receipt: IosReadyMain::Observed(proof),
            }),
            binding,
            api_view: None,
        };
        self.check_ready_main(&ticket)?;
        Ok(ticket)
    }

    async fn capture_observed_ios_read(
        &self,
        generation: u64,
        saved: &Arc<Value>,
    ) -> Result<Arc<ColdIosMeasurement>, MainPrerequisiteError> {
        let unknown = || MainPrerequisiteError::ReadyUnknown;
        let cached = self
            .ios_ready_session
            .read()
            .ok()
            .and_then(|slot| slot.as_ref()?.measurement.clone());
        let observation = tauri_plugin_polaris_ios::observe_current_measurement()
            .await
            .map_err(|_| unknown())?;
        if observation.capture.saved_digest != digest(saved)? {
            return Err(MainPrerequisiteError::ConfigurationChanged);
        }
        let api_secret = crate::runtime::management_api::clash_api_secret_in(saved);
        if api_secret.is_empty() {
            return Err(unknown());
        }
        let active = RuntimeIdentity {
            incarnation: observation.incarnation,
            applied_revision: observation.applied_revision,
            effective_digest: observation.effective_digest,
        };
        let api_port = observation.capture.api_port;
        let previous_carrier = cached.as_ref().filter(|proof| {
            proof.session == observation.session
                && proof.active == active
                && proof.api_port == api_port
                && proof.client.captured_transport_live()
        });
        let (client, binary_sha256) = if let Some(proof) = previous_carrier {
            (Arc::clone(&proof.client), proof.binary_sha256.clone())
        } else {
            let client = Arc::new(
                SingBoxApiClient::connect_captured(
                    Endpoint::new("127.0.0.1", api_port),
                    api_secret,
                )
                .await
                .map_err(|_| unknown())?,
            );
            let loaded = tauri_plugin_polaris_ios::tls_fingerprint_capabilities()
                .await
                .map_err(|_| unknown())?;
            let sha = loaded.binary_sha256;
            if sha.len() != 64
                || !sha
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(unknown());
            }
            (client, sha)
        };
        let targets = Arc::new(observation.capture.targets);
        let actual_id = read_ios_measurement_exit(
            &client,
            &active,
            observation.control_revision,
            &targets,
            saved,
        )
        .await?;
        self.publish_ios_measurement(
            ColdIosMeasurement {
                generation,
                session: observation.session,
                saved: Arc::downgrade(saved),
                targets,
                client,
                active,
                control_revision: observation.control_revision,
                binary_sha256,
                api_port,
                probe_port: observation.capture.probe_port,
                actual_id,
                epoch: uuid::Uuid::new_v4().to_string(),
                consumers_started: AtomicBool::new(false),
            },
            cached.as_ref(),
        )
    }

    fn publish_ios_measurement(
        &self,
        candidate: ColdIosMeasurement,
        expected: Option<&Arc<ColdIosMeasurement>>,
    ) -> Result<Arc<ColdIosMeasurement>, MainPrerequisiteError> {
        let unknown = || MainPrerequisiteError::ReadyUnknown;
        let generation = candidate.generation;
        let (proof, changed) = self
            .with_idle_core_generation(generation, || {
                self.config
                    .try_with_saved_commit(|latest| {
                        let mut slot = self.ios_ready_session.write().map_err(|_| unknown())?;
                        let owner = slot.as_mut().ok_or_else(unknown)?;
                        let observed = owner.live_observed_session();
                        if !candidate.belongs_to(generation, latest, observed) {
                            return Err(MainPrerequisiteError::Superseded);
                        }
                        if let Some(previous) = owner.measurement.as_ref() {
                            if !expected.is_some_and(|old| Arc::ptr_eq(previous, old)) {
                                return Err(MainPrerequisiteError::Superseded);
                            }
                            if previous.belongs_to(generation, latest, observed)
                                && Arc::ptr_eq(&previous.client, &candidate.client)
                                && previous.active == candidate.active
                                && previous.control_revision == candidate.control_revision
                                && previous.actual_id == candidate.actual_id
                                && previous.probe_port == candidate.probe_port
                            {
                                return Ok((Arc::clone(previous), false));
                            }
                        } else if expected.is_some() {
                            return Err(MainPrerequisiteError::Superseded);
                        }
                        let candidate = Arc::new(candidate);
                        owner.measurement = Some(Arc::clone(&candidate));
                        Ok((candidate, true))
                    })
                    .map_err(|_| unknown())?
            })
            .ok_or(MainPrerequisiteError::Superseded)??;
        if changed {
            tauri_plugin_polaris_ios::notify_vpn_status_changed();
        }
        Ok(proof)
    }

    pub(crate) async fn recheck_ios_measurement(
        &self,
        proof: &Arc<ColdIosMeasurement>,
    ) -> Result<(), MainPrerequisiteError> {
        let valid = async {
            let saved = proof.saved.upgrade()?;
            let actual = read_ios_measurement_exit(
                &proof.client,
                &proof.active,
                proof.control_revision,
                &proof.targets,
                &saved,
            )
            .await
            .ok()?;
            let status = tauri_plugin_polaris_ios::status().await.ok()?;
            (actual == proof.actual_id && proof.session.matches_running_status(&status))
                .then_some(())
        }
        .await
        .is_some();
        if valid {
            return Ok(());
        }
        let cleared = self
            .with_idle_core_generation(proof.generation, || {
                let mut slot = self.ios_ready_session.write().ok()?;
                let owner = slot.as_mut().filter(|owner| owner.has_measurement(proof))?;
                owner.measurement.take()
            })
            .flatten();
        if cleared.is_some() {
            tauri_plugin_polaris_ios::notify_vpn_status_changed();
        }
        Err(MainPrerequisiteError::ApiViewStale)
    }

    pub(super) fn check_ios_measurement(
        &self,
        proof: &Arc<ColdIosMeasurement>,
        saved: &Value,
    ) -> Result<(), MainPrerequisiteError> {
        let slot = self
            .ios_ready_session
            .read()
            .map_err(|_| MainPrerequisiteError::ReadyUnknown)?;
        let same = slot.as_ref().is_some_and(|owner| {
            proof.belongs_to(proof.generation, saved, owner.live_observed_session())
                && owner.has_measurement(proof)
        });
        if same {
            Ok(())
        } else {
            Err(MainPrerequisiteError::Superseded)
        }
    }

    pub(crate) fn ios_measurement_status(&self, generation: u64) -> Option<IosMeasurementStatus> {
        self.ios_observed_read(generation)
            .map(|proof| IosMeasurementStatus {
                server_id: Some(proof.actual_id.clone()),
                epoch: proof.epoch.clone(),
            })
    }

    pub(crate) fn ios_observed_read(&self, generation: u64) -> Option<Arc<ColdIosMeasurement>> {
        self.with_observed_ios_read(generation, |proof| Arc::clone(proof))
    }

    fn with_observed_ios_read<T>(
        &self,
        generation: u64,
        read: impl FnOnce(&Arc<ColdIosMeasurement>) -> T,
    ) -> Option<T> {
        self.with_idle_core_generation(generation, || {
            self.config
                .try_with_saved_commit(|saved| {
                    let slot = self.ios_ready_session.read().ok()?;
                    let owner = slot.as_ref()?;
                    if owner.stop_target.is_some() {
                        return None;
                    }
                    let proof = owner.measurement.as_ref()?;
                    proof
                        .belongs_to(generation, saved, owner.live_observed_session())
                        .then(|| read(proof))
                })
                .ok()
                .flatten()
        })
        .flatten()
    }

    pub(crate) fn activate_observed_ios_reads(
        self: &Arc<Self>,
        app: &tauri::AppHandle,
        generation: u64,
    ) -> bool {
        if let Some(proof) = self.ios_observed_read(generation) {
            if !proof.consumers_started.swap(true, Ordering::Relaxed) {
                proof.client.on_captured_transport_closed(Arc::new(
                    tauri_plugin_polaris_ios::notify_vpn_status_changed,
                ));
                if proof.logs_enabled() {
                    self.spawn_observed_ios_core_log(generation, proof);
                }
                crate::commands::misc::schedule_ipinfo_refresh(app, 0);
            }
            return true;
        }
        let claim = self
            .with_idle_core_generation(generation, || {
                let mut slot = self.ios_ready_session.write().ok()?;
                let owner = slot.as_mut().filter(|owner| owner.stop_target.is_none())?;
                let live = owner.live_observed_session()?.clone();
                let start = owner
                    .observed_read_attempt
                    .begin(generation, Instant::now());
                Some((live, start))
            })
            .flatten();
        let Some((live, start)) = claim else {
            return false;
        };
        if start {
            let runtime = Arc::clone(self);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let capture = || async {
                    let saved = runtime
                        .config
                        .current_snapshot()
                        .map_err(|_| MainPrerequisiteError::ReadyUnknown)?;
                    runtime.capture_observed_ios_read(generation, &saved).await
                };
                let acquire = async {
                    let result = capture().await;
                    // One short retry handles transitional Ready observations. Subsequent
                    // failures wait for the next real Ready refresh, with a cooldown.
                    if matches!(
                        result,
                        Err(MainPrerequisiteError::ReadyUnknown
                            | MainPrerequisiteError::ApiViewStale)
                    ) && runtime
                        .sleep_unless_superseded(generation, ObservedIosReadAttempt::RETRY_DELAY)
                        .await
                    {
                        let _ = capture().await;
                    }
                };
                tokio::select! {
                    () = runtime.wait_for_main_generation_change(generation) => return,
                    () = acquire => {}
                }
                let available = runtime.ios_observed_read(generation).is_some();
                let current = runtime.with_idle_core_generation(generation, || {
                    let mut slot = runtime.ios_ready_session.write().ok()?;
                    let owner = slot.as_mut()?;
                    if owner.stop_target.is_some() || owner.live_observed_session() != Some(&live) {
                        return None;
                    }
                    owner
                        .observed_read_attempt
                        .finish(generation, Instant::now(), available);
                    Some(())
                });
                if available && current.flatten().is_some() {
                    runtime.activate_observed_ios_reads(&app, generation);
                }
            });
        }
        true
    }

    pub(crate) fn take_observed_ios_log_history(
        &self,
        generation: u64,
        proof: &Arc<ColdIosMeasurement>,
    ) -> Option<bool> {
        self.with_idle_core_generation(generation, || {
            self.config
                .try_with_saved_commit(|saved| {
                    let mut slot = self.ios_ready_session.write().ok()?;
                    let owner = slot.as_mut()?;
                    if owner.stop_target.is_some()
                        || !owner.has_measurement(proof)
                        || !proof.belongs_to(generation, saved, owner.live_observed_session())
                    {
                        return None;
                    }
                    Some(!std::mem::replace(
                        &mut owner.observed_log_history_read,
                        true,
                    ))
                })
                .ok()
                .flatten()
        })
        .flatten()
    }

    pub(crate) fn ios_measurement_display_context(&self) -> Option<(u64, String, String, String)> {
        let generation = self.core_generation();
        self.ios_observed_read(generation).map(|proof| {
            (
                generation,
                proof.epoch.clone(),
                proof.active.effective_digest.clone(),
                proof.binary_sha256.clone(),
            )
        })
    }
}

async fn read_ios_measurement_exit(
    client: &SingBoxApiClient,
    active: &RuntimeIdentity,
    control_revision: u64,
    targets: &BTreeMap<String, String>,
    saved: &Value,
) -> Result<String, MainPrerequisiteError> {
    let stale = || MainPrerequisiteError::ApiViewStale;
    let groups = client.first_groups_snapshot().await.map_err(|_| stale())?;
    let caps = client
        .get_runtime_capabilities()
        .await
        .map_err(|_| stale())?;
    if !client.captured_transport_live()
        || caps.active.as_ref() != Some(active)
        || caps.control_revision != control_revision
    {
        return Err(stale());
    }
    super::super::native_auto::runtime_exit_id(Some(saved), Some(saved), &groups, targets)
        .ok_or_else(stale)
}
