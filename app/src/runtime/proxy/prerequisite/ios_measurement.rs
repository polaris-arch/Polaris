//! Read-only measurement authority for an already-running iOS PacketTunnel.

use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use std::time::Instant;

use polaris_config_engine::{
    builder::network_env::{has_effective_ssids, NetworkCanaryPlan},
    user_config::{
        app_config::UserConfig,
        network_profile::{deserialize_network_profiles, NetworkProfile},
    },
};
use polaris_ios_services::{
    ColdMeasurementStart, IosTrafficHistoryOwner, MeasurementTargets, ObservedNetworkCanary,
    ObservedSessionReceipt, ReadySessionReceipt,
};
use polaris_singbox_grpc::{
    daemon::{
        RuntimeConfigStatus, RuntimeConfigStatusRequest, RuntimeIdentity, RuntimeLookupState,
    },
    ClientError, ConnectionEventFrames, Endpoint, LogFrames, SingBoxApiClient,
};
use serde_json::{json, Value};

use super::super::native_auto::blocked_runtime_exit;
use super::super::network_canary::{
    query_canary, run_canary_probe, NetworkCanaryState, CANARY_PROBE_INTERVAL,
};
use super::super::{ProxyRuntime, ProxyStatus};
use super::{
    digest, ios_measurement_http_proxy, ios_measurement_pool_ports, ios_measurement_targets,
    read_ios_measurement_exit, ActionBinding, MainPrerequisiteError, ObservedIosReadAttempt,
    ObservedIosTargets, ReadyMainCore, ReadyMainTicket,
};
use crate::runtime::node_fingerprints::measurement_table_json;

pub(in crate::runtime::proxy) enum IosReadyMain {
    Started(Box<ReadySessionReceipt>),
    Observed(Arc<ColdIosMeasurement>),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IosMeasurementStatus {
    pub(crate) server_id: Option<String>,
    pub(crate) epoch: String,
    /// Nodes other than the current exit can be measured through the probe pool.
    pub(crate) pool: bool,
}

pub(crate) struct ColdIosMeasurement {
    generation: u64,
    session: ObservedSessionReceipt,
    saved: Weak<Value>,
    targets: Arc<ObservedIosTargets>,
    pub(super) client: Arc<SingBoxApiClient>,
    pub(super) active: RuntimeIdentity,
    control_revision: u64,
    pub(super) binary_sha256: String,
    api_secret: String,
    api_port: u16,
    probe_port: u16,
    probe_pool_ports: Vec<u16>,
    live_exit: Option<String>,
    pub(super) actual_id: Option<String>,
    blocks_exit: Option<bool>,
    pub(super) epoch: String,
    canary_plan: Option<NetworkCanaryPlan>,
    canary: NetworkCanaryState,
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

    pub(crate) fn canary_match(
        &self,
        proxy: &ProxyRuntime,
        id: &str,
        ssids: &[String],
    ) -> Option<bool> {
        self.with_current(proxy, || self.canary.matched(id, ssids))
            .flatten()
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

    pub(crate) fn exit_blocked(&self) -> bool {
        self.blocks_exit == Some(true)
    }

    pub(crate) fn http_probe(&self) -> Option<super::LocalHttpProxy> {
        ios_measurement_http_proxy(self.live_exit.as_deref(), self.probe_port).ok()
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
    network_canary: Option<&NetworkCanaryPlan>,
) -> Option<ColdMeasurementStart> {
    let targets = ios_measurement_targets(effective, emitted, api_port, probe_port)?;
    Some(ColdMeasurementStart {
        saved_digest: digest(saved).ok()?,
        targets_digest: ObservedIosTargets::binding_digest(&measurement_table_json(saved)).ok()?,
        targets,
        blocks_exit: blocked_runtime_exit(saved),
        api_port,
        probe_port,
        probe_pool_ports: ios_measurement_pool_ports(emitted),
        network_canary: network_canary.and_then(|plan| {
            Some(ObservedNetworkCanary {
                port: plan.port,
                mapping_digest: Some(canary_mapping_digest(plan)?),
                conditions_digest: None,
            })
        }),
    })
}

fn canary_mapping_digest(plan: &NetworkCanaryPlan) -> Option<String> {
    let mapping: Vec<_> = plan
        .canaries
        .iter()
        .map(|entry| (&entry.profile_id, &entry.domain, &entry.ssids))
        .collect();
    digest(&serde_json::to_value(mapping).ok()?).ok()
}

fn canary_conditions_digest(plan: &NetworkCanaryPlan) -> String {
    // One length byte and the raw SSID bytes, then a zero terminator per scene.
    // The builder has already sorted and validated each SSID set.
    let mut bytes = Vec::new();
    for entry in &plan.canaries {
        for ssid in &entry.ssids {
            bytes.push(u8::try_from(ssid.len()).expect("validated SSIDs fit in 32 bytes"));
            bytes.extend_from_slice(ssid.as_bytes());
        }
        bytes.push(0);
    }
    polaris_updater::sha256_hex(&bytes)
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
        binding.bind_ios_measurement_target(
            proof.actual_id.as_deref(),
            &proof.targets.saved,
            !proof.probe_pool_ports.is_empty(),
        )?;
        let ticket = ReadyMainTicket {
            core: Arc::new(ReadyMainCore {
                generation,
                saved_digest: binding.saved_digest.clone(),
                emission_digest: proof.active.effective_digest.clone(),
                targets: Arc::clone(&proof.targets.saved),
                status: ProxyStatus {
                    clash_api_port: proof.api_port,
                    ..ProxyStatus::default()
                },
                api_secret: proof.api_secret.clone(),
                probe_ports: proof.probe_pool_ports.clone(),
                local_http_proxy: proof.http_probe(),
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
        let profiles = saved
            .get("networkProfiles")
            .and_then(|value| deserialize_network_profiles(value).ok())
            .unwrap_or_default();
        let observation = polaris_ios_services::observe_current_measurement(
            profiles.iter().any(has_effective_ssids),
        )
        .await
        .map_err(|_| unknown())?;
        let api_secret = crate::runtime::management_api::clash_api_secret_in(saved);
        if api_secret.is_empty() {
            return Err(unknown());
        }
        let active = RuntimeIdentity {
            incarnation: observation.incarnation,
            applied_revision: observation.applied_revision,
            effective_digest: observation.effective_digest,
        };
        let api_port = observation.api_port;
        let probe_port = observation.probe_port;
        let previous_carrier = cached.as_ref().filter(|proof| {
            proof.generation == generation
                && proof.session == observation.session
                && proof.active == active
                && proof.api_port == api_port
                && proof.api_secret == api_secret
                && proof.client.captured_transport_live()
        });
        let (client, binary_sha256) = if let Some(proof) = previous_carrier {
            (Arc::clone(&proof.client), proof.binary_sha256.clone())
        } else {
            let client = Arc::new(
                SingBoxApiClient::connect_captured(
                    Endpoint::new("127.0.0.1", api_port),
                    api_secret.clone(),
                )
                .await
                .map_err(|_| unknown())?,
            );
            let loaded = polaris_ios_services::tls_fingerprint_capabilities()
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
        let connections = measurement_table_json(saved);
        let (live_targets, exact, blocks_exit, hot_status) = self
            .observed_ios_measurement_binding(
                &client,
                &active,
                observation.control_revision,
                saved,
                &connections,
                observation.targets,
            )
            .await?;
        let previous = previous_carrier.filter(|proof| proof.probe_port == probe_port);
        let targets = previous
            .filter(|proof| {
                std::ptr::eq(proof.saved.as_ptr(), saved.as_ref())
                    && proof.targets.live == live_targets
            })
            .map(|proof| Arc::clone(&proof.targets))
            .unwrap_or_else(|| {
                Arc::new(ObservedIosTargets::for_saved(
                    live_targets,
                    exact,
                    connections,
                    previous.map(|proof| proof.targets.as_ref()),
                ))
            });
        let live_exit = read_ios_measurement_exit(
            &client,
            &active,
            observation.control_revision,
            &targets.live,
            blocks_exit,
        )
        .await?;
        let actual_id = targets.saved_exit(live_exit.as_deref()).map(str::to_owned);
        // The same session, graph and exit keep their epoch through a recapture, so
        // results already measured for them stay current. Saved settings stay out: a
        // subscription refresh rewrites them without touching the tunnel, and the ledger
        // already compares each node's connection and the test URL on its own.
        let epoch = digest(&json!([
            generation,
            observation.session.session_id(),
            observation.session.request_id(),
            observation.session.config_digest(),
            observation.session.extension_generation(),
            &active.incarnation,
            active.applied_revision,
            &active.effective_digest,
            &live_exit,
            &actual_id,
            probe_port,
        ]))?;
        let canary_plan = self
            .resolve_observed_canary(saved, &profiles, observation.network_canary, hot_status)
            .await;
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
                api_secret,
                api_port,
                probe_port,
                probe_pool_ports: observation.probe_pool_ports,
                live_exit,
                actual_id,
                blocks_exit,
                epoch,
                canary_plan,
                canary: NetworkCanaryState::default(),
                consumers_started: AtomicBool::new(false),
            },
            cached.as_ref(),
        )
    }

    pub(in crate::runtime::proxy) async fn observed_ios_measurement_binding(
        &self,
        client: &SingBoxApiClient,
        active: &RuntimeIdentity,
        control_revision: u64,
        saved: &Arc<Value>,
        connections: &BTreeMap<String, String>,
        targets: MeasurementTargets,
    ) -> Result<
        (
            BTreeMap<String, String>,
            bool,
            Option<bool>,
            Option<RuntimeConfigStatus>,
        ),
        MainPrerequisiteError,
    > {
        let mut hot_status = None;
        let binding = match targets {
            MeasurementTargets::Boot(binding) => Some(binding),
            MeasurementTargets::Legacy {
                saved_digest,
                targets,
            } => {
                if saved_digest != digest(saved)? {
                    return Err(MainPrerequisiteError::ConfigurationChanged);
                }
                return Ok((targets, true, Some(blocked_runtime_exit(saved)), None));
            }
            MeasurementTargets::Hot(binding) => {
                hot_status = Some(
                    Self::verify_hot_measurement_graph(client, active, control_revision).await?,
                );
                // A projected hot candidate can use only part of saved D, and
                // Core tags are reusable names. Only an attested original
                // binding can carry App node IDs across a graph change.
                binding
            }
        };
        let Some(binding) = binding else {
            return Ok((BTreeMap::new(), false, None, hot_status));
        };
        let exact = binding.targets_digest == ObservedIosTargets::binding_digest(connections)?
            // A tunnel already running during an App upgrade used the original array.
            || binding.targets_digest == digest(&saved["servers"])?;
        let blocks_exit =
            (binding.blocks_exit == blocked_runtime_exit(saved)).then_some(binding.blocks_exit);
        Ok((binding.targets, exact, blocks_exit, hot_status))
    }

    // Recover the same graph even if the former host died before receiving its
    // response. Core must confirm that this live graph, and its App D, committed.
    async fn verify_hot_measurement_graph(
        client: &SingBoxApiClient,
        active: &RuntimeIdentity,
        control_revision: u64,
    ) -> Result<RuntimeConfigStatus, MainPrerequisiteError> {
        let stale = || MainPrerequisiteError::ApiViewStale;
        let status = client
            .get_runtime_config_status(RuntimeConfigStatusRequest {
                contract_version: 1,
                transaction_id: String::new(),
                runtime_incarnation: active.incarnation.clone(),
            })
            .await
            .map_err(|_| stale())?;
        if status.contract_version != 1
            || status.lookup_state != RuntimeLookupState::ActiveOnly as i32
            || status.active.as_ref() != Some(active)
            || status.control_revision < control_revision
            || status.persistence_mode != "app_authoritative_regeneration"
            || status.durable_applied_digest != active.effective_digest
            || !status.durable_owner_reload_acknowledged
            || status.durable_desired_state_digest.len() != 64
            || status.durable_desired_state_revision.is_empty()
        {
            return Err(stale());
        }
        Ok(status)
    }

    async fn resolve_observed_canary(
        &self,
        saved: &Arc<Value>,
        profiles: &[NetworkProfile],
        canary: Option<ObservedNetworkCanary>,
        hot_status: Option<RuntimeConfigStatus>,
    ) -> Option<NetworkCanaryPlan> {
        let canary = canary?;
        let plan = NetworkCanaryPlan::for_profiles(profiles, canary.port)?;
        if let Some(expected) = canary.mapping_digest {
            return (canary_mapping_digest(&plan)? == expected).then_some(plan);
        }
        let status = hot_status?;
        if canary_conditions_digest(&plan) != canary.conditions_digest? {
            return None;
        }
        // The ordinal conditions alone cannot identify scenes. Core must have
        // durably acknowledged this exact desired document for this graph.
        let store = self.config.clone();
        let saved = Arc::clone(saved);
        let current = tokio::task::spawn_blocking(move || {
            store.with_durable_runtime_owner(&saved, |digest, revision| {
                status.durable_desired_state_digest == digest
                    && status.durable_desired_state_revision == revision
            })
        })
        .await
        .ok()?
        .ok()?;
        current.then_some(plan)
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
                                && previous.epoch == candidate.epoch
                                && previous.probe_pool_ports == candidate.probe_pool_ports
                                && previous.canary_plan == candidate.canary_plan
                            {
                                return Ok((Arc::clone(previous), false));
                            }
                        } else if expected.is_some() {
                            return Err(MainPrerequisiteError::Superseded);
                        }
                        let candidate = Arc::new(candidate);
                        owner.measurement = Some(Arc::clone(&candidate));
                        owner.closing_epoch = None;
                        Ok((candidate, true))
                    })
                    .map_err(|_| unknown())?
            })
            .ok_or(MainPrerequisiteError::Superseded)??;
        if changed {
            polaris_ios_services::notify_vpn_status_changed();
        }
        Ok(proof)
    }

    pub(crate) async fn recheck_ios_measurement(
        &self,
        proof: &Arc<ColdIosMeasurement>,
    ) -> Result<(), MainPrerequisiteError> {
        // The obsolete ticket cannot authorize a read, but its graph evidence
        // can be reused by a new capture of the same provider after a save.
        if proof.saved.strong_count() == 0 {
            return Err(MainPrerequisiteError::Superseded);
        }
        let valid = async {
            let live_exit = read_ios_measurement_exit(
                &proof.client,
                &proof.active,
                proof.control_revision,
                &proof.targets.live,
                proof.blocks_exit,
            )
            .await
            .ok()?;
            let status = polaris_ios_services::status().await.ok()?;
            (live_exit == proof.live_exit && proof.session.matches_running_status(&status))
                .then_some(())
        }
        .await
        .is_some();
        if valid {
            return Ok(());
        }
        let cleared = self
            .with_idle_core_generation(proof.generation, || {
                self.config
                    .try_with_saved_commit(|saved| {
                        if !std::ptr::eq(proof.saved.as_ptr(), saved) {
                            return None;
                        }
                        let mut slot = self.ios_ready_session.write().ok()?;
                        let owner = slot.as_mut().filter(|owner| owner.has_measurement(proof))?;
                        owner.measurement.take()
                    })
                    .ok()
                    .flatten()
            })
            .flatten();
        if cleared.is_some() {
            polaris_ios_services::notify_vpn_status_changed();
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
                server_id: proof.actual_id.clone(),
                epoch: proof.epoch.clone(),
                pool: !proof.probe_pool_ports.is_empty() && !proof.targets.saved.is_empty(),
            })
    }

    pub(crate) fn ios_observed_read(&self, generation: u64) -> Option<Arc<ColdIosMeasurement>> {
        self.with_observed_ios_read(generation, |proof| Arc::clone(proof))
    }

    pub(crate) fn with_ios_traffic_history_owner<T>(
        &self,
        generation: u64,
        observed: Option<&ColdIosMeasurement>,
        read: impl FnOnce(IosTrafficHistoryOwner) -> T,
    ) -> Option<T> {
        if let Some(proof) = observed {
            return proof.with_current(self, || {
                read(IosTrafficHistoryOwner {
                    session_id: proof.session.session_id().to_owned(),
                    request_id: proof.session.request_id().to_owned(),
                    config_digest: proof.session.config_digest().to_owned(),
                    extension_generation: proof.session.extension_generation(),
                })
            });
        }
        self.with_idle_core_generation(generation, || {
            let slot = self.ios_ready_session.read().ok()?;
            let owner = slot.as_ref().filter(|owner| {
                owner.generation == generation
                    && owner.stop_target.is_none()
                    && owner.stopped.is_none()
            })?;
            let ready = owner.ready.as_ref()?;
            Some(read(IosTrafficHistoryOwner {
                session_id: ready.session_id().to_owned(),
                request_id: ready.request_id().to_owned(),
                config_digest: ready.config_digest().to_owned(),
                extension_generation: ready.extension_generation(),
            }))
        })
        .flatten()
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

    pub(crate) fn activate_observed_ios_reads(self: &Arc<Self>, generation: u64) -> bool {
        let Some(product) = crate::ios_product::current()
            .filter(|product| Arc::ptr_eq(&product.runtime.proxy, self))
        else {
            return false;
        };
        let executor = product.executor.handle();
        if let Some(proof) = self.ios_observed_read(generation) {
            if !proof.consumers_started.swap(true, Ordering::Relaxed) {
                proof.client.on_captured_transport_closed(Arc::new(
                    polaris_ios_services::notify_vpn_status_changed,
                ));
                if proof.logs_enabled() {
                    self.spawn_observed_ios_core_log(executor, generation, Arc::clone(&proof));
                }
                if let Some(saved) = proof.saved.upgrade() {
                    crate::runtime::measurement_ledger::relaunch::restore(
                        self.config.dir(),
                        &saved,
                        &proof.session,
                        (
                            generation,
                            &proof.epoch,
                            &proof.active.effective_digest,
                            &proof.binary_sha256,
                        ),
                    );
                }
                self.spawn_observed_network_canary(executor, generation, Arc::clone(&proof));
                product.start_observed_ios_probes(proof);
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
            executor.spawn(async move {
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
                    runtime.activate_observed_ios_reads(generation);
                }
            });
        }
        true
    }

    fn spawn_observed_network_canary(
        self: &Arc<Self>,
        executor: &tokio::runtime::Handle,
        generation: u64,
        proof: Arc<ColdIosMeasurement>,
    ) {
        let Some(plan) = proof.canary_plan.clone() else {
            return;
        };
        let (session, _) = proof.canary.arm(Some(plan));
        let runtime = Arc::clone(self);
        executor.spawn(async move {
            let invalidated = async {
                while proof.is_observed_owner(&runtime) {
                    tokio::time::sleep(CANARY_PROBE_INTERVAL).await;
                }
            };
            let observe = run_canary_probe(
                &proof.canary,
                session,
                CANARY_PROBE_INTERVAL,
                |address, domain| {
                    let proof = &proof;
                    let runtime = &runtime;
                    async move {
                        if proof.is_current(runtime) {
                            query_canary(address, domain).await
                        } else {
                            None
                        }
                    }
                },
                || {
                    if proof.is_current(&runtime) {
                        runtime.emit_network_profile_match_changed();
                    }
                },
            );
            tokio::select! {
                biased;
                () = runtime.wait_for_main_generation_change(generation) => {}
                () = invalidated => {}
                () = observe => {}
            }
            if proof.canary.disarm() {
                runtime.emit_network_profile_match_changed();
            }
        });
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
