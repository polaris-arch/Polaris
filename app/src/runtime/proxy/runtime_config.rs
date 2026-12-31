//! Additive, capability-negotiated configuration transactions. A failed transaction
//! never authorizes a core restart. Startup facts are retained, not reallocated.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{atomic::Ordering, Arc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::hot_switch::SwitchOutcome;
use super::management_api::select_local_http_proxy;
use super::selector_reconcile::ExitSelectionSource;
use super::{LocalHttpProxy, ProxyRuntime};
use crate::runtime::config::{PreparedConfigEdit, SavedCommitError};
use crate::runtime::management_api::SELECTOR_WRITE_FENCE;
use crate::runtime::route_binding::{
    fail_open_runtime_binding_plan, plan_protected_runtime_bindings,
    protected_generated_policy_compatible, ProtectedBindingPlan, ProtectedPhysicalRoot,
};
use crate::runtime::tailscale_login_core::{
    BusyReason, ClaimError, ClaimStateKind, Drain, RuntimeClaimGuard, Settle, TxnKey,
};
use polaris_config_engine::builder::custom_rule_files::build_custom_rule_files;
use polaris_config_engine::builder::generate::{dashboard_enabled_on, generate_running_candidate};
use polaris_config_engine::builder::helpers::MIXED_INBOUND_TAG;
use polaris_config_engine::builder::inbounds::emits_tun_strict_route;
use polaris_config_engine::builder::mesh_mode::{
    has_compiled_modes, selected_mode, MESH_DIRECT, NORMAL,
};
use polaris_config_engine::builder::outbounds::INVALID_REASON_VISION_TRANSPORT;
use polaris_config_engine::builder::route::{
    mesh_selected_exit_falls_back_to_direct, subscription_update_route_uses_proxy,
};
use polaris_config_engine::builder::system_interfaces::{
    ensure_userspace_endpoints, INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM,
};
use polaris_config_engine::builder::GenerateConfigDeps;
use polaris_config_engine::singbox::{Outbound, SingBoxConfig};
use polaris_config_engine::user_config::auto_select::referenced_targets;
use polaris_config_engine::user_config::builtin_geo_rulesets::{
    builtin_geo_rulesets, find_builtin, resolve_builtin_rule_set_ref_meta,
};
#[cfg(any(mobile, test))]
use polaris_config_engine::user_config::dns_constants::is_sentinel_selection;
use polaris_config_engine::user_config::dns_constants::{is_block_selection, is_direct_selection};
use polaris_config_engine::user_config::normalize::normalize_token;
use polaris_config_engine::user_config::proxy_mode::ProxyMode;
use polaris_config_engine::user_config::rule::{
    resource_file_usable, RuleAction, RuleResourceFormat,
};
use polaris_config_engine::user_config::system_proxy_bypass::DEFAULT_BYPASS_LAN;
use polaris_config_engine::user_config::{default_region_routing, rule_conditions, UserConfig};
use polaris_helper_proto::Platform;
#[cfg(mobile)]
use polaris_singbox_grpc::ExitIpProbeError;
use polaris_singbox_grpc::{daemon, Endpoint, RuntimeConfigError, SingBoxApiClient};
use polaris_stats_engine::diagnostic_report::{DiagnosticReportSource, RuntimeOmission};
use polaris_store::backup::{pick_categories, BackupCategory};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::MutexGuard as AsyncMutexGuard;
use tokio::time::Instant;
pub(crate) mod api_handoff;
pub(crate) mod host_effects;
mod impact_confirmation;
use api_handoff::{ApiChannelHandoff, ApiEndpoint, ApiRelayEpoch};
use impact_confirmation::PreparedImpactChoice;
#[cfg(not(test))]
use impact_confirmation::RuntimeImpactPreview;
#[cfg(test)]
pub(super) use impact_confirmation::RuntimeImpactPreview;

const CLIENT_IMPACT_POLICY_VERSION: u32 = 1;
// Pinned Core box_runtime_plan.go runtimePlanLimit. Reserve before every Apply,
// including a delayed impact confirmation; never evict an unobserved PENDING or
// sticky UNKNOWN to make room for another native owner.
const NATIVE_RETIREMENT_OBSERVATION_LIMIT: usize = 256;

const HOT_EDIT_WRITER_RETRY_LIMIT: Duration = Duration::from_millis(150);
const HOT_EDIT_WRITER_RETRY_INTERVAL: Duration = Duration::from_millis(10);
const RULE_RESOURCE_OBSERVATION_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(any(mobile, test))]
const EXIT_IP_PROBE_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncryptedDnsIssue {
    Failed,
    FakeIpFallback,
}

#[cfg(any(mobile, test))]
#[derive(PartialEq, Eq)]
struct ExitIpLeaf {
    server_id: String,
    tag: String,
}

#[cfg(any(mobile, test))]
pub(crate) struct RuntimeExitIpRoute {
    generation: u64,
    intent: u64,
    settle_epoch: u64,
    leaf: ExitIpLeaf,
    #[cfg(mobile)]
    pairing: RuntimePairing,
    api_epoch: Arc<ApiRelayEpoch>,
    control: Arc<SingBoxApiClient>,
    baseline_active: daemon::RuntimeIdentity,
    baseline_control_revision: u64,
}

#[derive(Clone, PartialEq)]
pub(crate) struct ExitIpHttpRoute {
    pub(crate) proxy: LocalHttpProxy,
    generation: u64,
    intent: u64,
    active: Option<daemon::RuntimeIdentity>,
    control_revision: u64,
}

#[cfg(mobile)]
#[derive(Debug)]
pub(crate) enum ExitIpCapabilitiesError {
    Deadline,
    Unavailable,
    Mismatch,
}

#[cfg(any(mobile, test))]
fn pinned_exit_ip_leaf(
    config: &Value,
    snapshot: &super::hot_switch::SwitchSnapshot,
) -> Option<ExitIpLeaf> {
    if config
        .get("selectionIntent")
        .is_some_and(|intent| !intent.is_null())
        || matches!(
            config.get("proxyMode").and_then(Value::as_str),
            Some("direct" | "block")
        )
    {
        return None;
    }
    let id = config.get("selectedServerId")?.as_str()?;
    if is_sentinel_selection(Some(id)) {
        return None;
    }
    let mut nodes = config
        .get("servers")?
        .as_array()?
        .iter()
        .filter(|node| node.get("id").and_then(Value::as_str) == Some(id));
    nodes.next()?;
    if nodes.next().is_some() {
        return None;
    }
    let tag = snapshot.id_to_tag.get(id)?;
    (!snapshot.endpoint_tags.contains(tag) && !snapshot.static_detours.contains_key(tag)).then(
        || ExitIpLeaf {
            server_id: id.to_owned(),
            tag: tag.clone(),
        },
    )
}

#[cfg(any(mobile, test))]
fn verified_exit_ip_trace(
    request: &daemon::ProbeExitIpRequest,
    response: daemon::ProbeExitIpResponse,
) -> Option<Vec<u8>> {
    (request.expected.is_some()
        && response.active == request.expected
        && response.control_revision == request.expected_control_revision
        && response.leaf_tag == request.leaf_tag)
        .then_some(response.trace_body)
}

#[cfg(any(mobile, test))]
fn exit_ip_graph_matches(
    capabilities: &daemon::RuntimeCapabilities,
    active: &daemon::RuntimeIdentity,
    control_revision: u64,
) -> bool {
    // The graph identity belongs to the App's published R. Selector-only writes
    // may advance control without replacing the graph; Core rechecks that exact
    // current revision and the actual leaf before it opens the probe connection.
    capabilities.exit_ip_probe_version == EXIT_IP_PROBE_VERSION
        && capabilities.active.as_ref() == Some(active)
        && capabilities.control_revision >= control_revision
}

fn runtime_plan_ticket_is_live(expires_at_unix_milli: i64) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    expires_at_unix_milli > 0 && (expires_at_unix_milli as u128) > now.as_millis()
}

/// A disk-only withdrawal must leave every other saved field and the node
/// roster intact. Within edited nodes, each changed field must return to R.
fn withdraws_saved_node_edit(edit: &PreparedConfigEdit, running: &Value) -> bool {
    let (Some(before), Some(after), Some(applied)) = (
        edit.previous.as_object(),
        edit.candidate.as_object(),
        running.get("servers").and_then(Value::as_array),
    ) else {
        return false;
    };
    if before
        .keys()
        .chain(after.keys().filter(|key| !before.contains_key(*key)))
        .any(|key| key != "servers" && before.get(key) != after.get(key))
    {
        return false;
    }
    let (Some(before), Some(after)) = (
        before.get("servers").and_then(Value::as_array),
        after.get("servers").and_then(Value::as_array),
    ) else {
        return false;
    };
    before.len() == after.len()
        && before.iter().zip(after).all(|(before, after)| {
            if before == after {
                return true;
            }
            let Some(id) = after.get("id").and_then(Value::as_str) else {
                return false;
            };
            let Some(running) = applied
                .iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
            else {
                return false;
            };
            let protocol = after.get("protocol");
            before.get("id").and_then(Value::as_str) == Some(id)
                && (after == running
                    || (before.get("protocol") == protocol
                        && running.get("protocol") == protocol
                        && restores_running_fields(Some(before), Some(after), Some(running))))
        })
}

fn restores_running_fields(
    before: Option<&Value>,
    after: Option<&Value>,
    running: Option<&Value>,
) -> bool {
    if before == after || after == running {
        return true;
    }
    match (before, after, running) {
        (Some(Value::Object(before)), Some(Value::Object(after)), Some(Value::Object(running))) => {
            before.iter().all(|(key, value)| {
                restores_running_fields(Some(value), after.get(key), running.get(key))
            }) && after
                .iter()
                .filter(|(key, _)| !before.contains_key(*key))
                .all(|(key, value)| running.get(key) == Some(value))
        }
        _ => false,
    }
}

// The protocol is an authenticated observation of a previously byte/source-admitted
// core. Its manifest digest is metadata, NOT a signature or substitute for that
// admission. A concrete expected build digest must come from the reviewed receipt.
const RUNTIME_PROTOCOL_METHODS: [&str; 6] = [
    "GetRuntimeCapabilities",
    "PlanRuntimeConfig",
    "ApplyRuntimeConfig",
    "GetRuntimeConfigStatus",
    "RetryRuntimePersistence",
    "AcknowledgeRuntimePersistence",
];
const PLAN_PRECONDITION_CHANGED: &str = "PLAN_PRECONDITION_CHANGED";
const RUNTIME_APPLY_REPLANS: u8 = 2;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct RuntimePairing {
    protocol: daemon::RuntimeFieldCapability,
    implementation_manifest_digest: String,
    client_impact_policy_version: u32,
    // A successfully started legacy unsupported graph has no runtime coordinator.
    // None is retained as None; a later coordinator cannot join this old baseline.
    incarnation: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(super) enum RuntimePairingError {
    Starting,
    Invalid,
}

fn runtime_platform_build() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "x86" => "386",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}/{arch}")
}

fn sha256_metadata(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Pure protocol/instance validation; never creates provenance from an RPC.
/// Full-schema support, optional build features and unbound persistence are not
/// admission gates. Only the explicit started-unsupported marker proves that a
/// legacy graph finished Start; eligibility errors alone do not prove readiness.
pub(super) fn observe_runtime_pairing(
    capabilities: &daemon::RuntimeCapabilities,
) -> Result<RuntimePairing, RuntimePairingError> {
    let invalid = RuntimePairingError::Invalid;
    if capabilities.contract_version != 1
        || !sha256_metadata(&capabilities.implementation_manifest_digest)
    {
        return Err(invalid);
    }
    let mut protocols = capabilities
        .fields
        .iter()
        .filter(|field| field.effective_path == "runtime.protocol");
    let Some(protocol) = protocols.next() else {
        return Err(invalid);
    };
    if protocols.next().is_some()
        || protocol.variant != "polaris-daily-runtime-v1"
        || protocol.adapter_version != "1"
        || protocol.platform_build != runtime_platform_build()
        || protocol.update_class != 0 // frozen RUNTIME_UPDATE_UNSPECIFIED
        || !protocol
            .conditions
            .iter()
            .map(String::as_str)
            .eq(RUNTIME_PROTOCOL_METHODS)
    {
        return Err(invalid);
    }
    let instances: Vec<_> = capabilities
        .fields
        .iter()
        .filter(|field| field.effective_path == "runtime.instance")
        .collect();
    if instances.iter().any(|field| {
        field.conditions.len() != 1
            || field.conditions[0].trim().is_empty()
            || (field.variant == "PENDING_ADAPTER" && field.conditions[0] == "runtime")
            || (matches!(
                field.variant.as_str(),
                "RUNTIME_STARTING" | "RUNTIME_STARTED_UNSUPPORTED"
            ) && field.conditions[0] != "runtime")
            || (field.variant == "OWNER_PERSISTENCE_UNBOUND"
                && field.conditions[0] != "runtime.persistence")
            || matches!(
                field.variant.as_str(),
                "RUNTIME_STOPPED" | "RUNTIME_GRAPH_UNAVAILABLE" | "INITIAL_CONFIG_ENCODING_FAILED"
            )
    }) {
        return Err(invalid);
    }
    let starting = instances
        .iter()
        .any(|field| field.variant == "RUNTIME_STARTING");
    let unsupported_markers = instances
        .iter()
        .filter(|field| field.variant == "RUNTIME_STARTED_UNSUPPORTED")
        .count();
    if unsupported_markers > 1 {
        return Err(invalid);
    }
    let unsupported = unsupported_markers == 1
        && instances.iter().any(|field| {
            field.variant == "RUNTIME_STARTED_UNSUPPORTED" && field.conditions[0] == "runtime"
        });
    if starting {
        return Err(
            if capabilities.connected_hot_enabled
                || unsupported
                || instances.iter().any(|field| {
                    !matches!(
                        field.variant.as_str(),
                        "RUNTIME_STARTING" | "PENDING_ADAPTER" | "OWNER_PERSISTENCE_UNBOUND"
                    )
                })
            {
                invalid
            } else {
                RuntimePairingError::Starting
            },
        );
    }
    let incarnation = if capabilities.connected_hot_enabled {
        if unsupported
            || instances
                .iter()
                .any(|field| field.variant != "OWNER_PERSISTENCE_UNBOUND")
        {
            return Err(invalid);
        }
        let Some(active) = capabilities.active.as_ref().filter(|active| {
            !active.incarnation.trim().is_empty()
                && active.incarnation.len() <= 256
                && active.applied_revision != 0
                && sha256_metadata(&active.effective_digest)
        }) else {
            return Err(invalid);
        };
        Some(active.incarnation.clone())
    } else {
        if !unsupported
            || unsupported_runtime_paths(capabilities).is_empty()
            || instances.iter().any(|field| {
                !matches!(
                    field.variant.as_str(),
                    "RUNTIME_STARTED_UNSUPPORTED" | "PENDING_ADAPTER" | "OWNER_PERSISTENCE_UNBOUND"
                )
            })
            || capabilities.active.as_ref().is_some_and(|active| {
                !active.incarnation.is_empty()
                    || active.applied_revision != 0
                    || !active.effective_digest.is_empty()
            })
        {
            return Err(invalid);
        }
        None
    };
    Ok(RuntimePairing {
        protocol: protocol.clone(),
        implementation_manifest_digest: capabilities.implementation_manifest_digest.clone(),
        client_impact_policy_version: if capabilities
            .supported_client_impact_policy_versions
            .contains(&CLIENT_IMPACT_POLICY_VERSION)
        {
            CLIENT_IMPACT_POLICY_VERSION
        } else {
            0
        },
        incarnation,
    })
}

pub(super) fn runtime_pairing_matches(
    pairing: &RuntimePairing,
    capabilities: &daemon::RuntimeCapabilities,
) -> bool {
    observe_runtime_pairing(capabilities).as_ref() == Ok(pairing)
}

fn unsupported_runtime_paths(capabilities: &daemon::RuntimeCapabilities) -> Vec<String> {
    capabilities
        .fields
        .iter()
        .filter(|field| {
            field.effective_path == "runtime.instance" && field.variant == "PENDING_ADAPTER"
        })
        .flat_map(|field| field.conditions.clone())
        .collect()
}

fn new_tailscale_state_scopes<'a>(
    accepted: &'a SingBoxConfig,
    candidate: &'a SingBoxConfig,
) -> impl Iterator<Item = &'a polaris_config_engine::singbox::Endpoint> {
    let owned = accepted.endpoints.as_deref().unwrap_or_default();
    candidate
        .endpoints
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|endpoint| endpoint.type_field == "tailscale")
        .filter(|endpoint| {
            !owned.iter().any(|old| {
                old.type_field == "tailscale"
                    && old.tag == endpoint.tag
                    && old.state_directory == endpoint.state_directory
                    && old.taildrop_directory == endpoint.taildrop_directory
            })
        })
}

/// Tailscale node IDs the accepted graph runs and the candidate drops.
fn removed_tailscale_state_scopes(
    accepted: &SingBoxConfig,
    candidate: &SingBoxConfig,
) -> Vec<String> {
    new_tailscale_state_scopes(candidate, accepted)
        .filter_map(tailscale_node_id)
        .collect()
}

fn tailscale_node_id(endpoint: &polaris_config_engine::singbox::Endpoint) -> Option<String> {
    std::path::Path::new(endpoint.state_directory.as_deref()?)
        .file_name()?
        .to_str()
        .map(str::to_owned)
}

#[cfg(any(target_os = "ios", test))]
fn ios_tailscale_endpoint_manageable(
    root: &std::path::Path,
    endpoint: &polaris_config_engine::singbox::Endpoint,
) -> bool {
    use std::path::{Component, Path, PathBuf};
    let Some((id, (state, taildrop))) = tailscale_node_id(endpoint).zip(
        endpoint
            .state_directory
            .as_deref()
            .zip(endpoint.taildrop_directory.as_deref()),
    ) else {
        return false;
    };
    let Ok(logical) = polaris_mesh::tailscale_state::tailscale_state_dir(root, &id) else {
        return false;
    };
    if taildrop.contains('\0') {
        return false;
    }
    let taildrop = Path::new(taildrop);
    let Ok(relative) = taildrop.strip_prefix(&logical) else {
        return false;
    };
    endpoint.ssh_server != Some(true)
        && logical.as_os_str() == state
        && !relative.as_os_str().is_empty()
        && relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && logical
            .join(relative.components().collect::<PathBuf>())
            .as_os_str()
            == taildrop.as_os_str()
}

/// Desktop direct and helper births own every Tailscale writer of their
/// process. Windows additionally needs the running Core's directory capability.
const DESKTOP_TAILSCALE_HOT: bool = cfg!(any(target_os = "linux", target_os = "macos", windows));

/// A connected apply's Tailscale reservation. The guard withdraws on Drop
/// until `arm`; every clone of the pending operation shares it.
type TailscaleRuntimeClaim = Arc<std::sync::Mutex<RuntimeClaimGuard>>;

enum TailscaleAdmission {
    Restart(&'static str),
    Decline(Box<RuntimeApplyResult>),
}

/// One reason per waited node; the replay polls exactly these IDs.
fn tailscale_deferred(reason: BusyReason, ids: &[String]) -> RuntimeApplyResult {
    let mut result = RuntimeApplyResult::status("deferred");
    result
        .reasons
        .extend(ids.iter().map(|id| RuntimeApplyReason {
            code: reason.code(),
            path: format!("{TAILSCALE_REASON_PATH}{id}"),
        }));
    result
}

const TAILSCALE_REASON_PATH: &str = "endpoints.tailscale.";
#[cfg(target_os = "android")]
const ANDROID_TAILSCALE_QUARANTINED: &str = "androidTailscaleAdmissionQuarantined";
#[cfg(target_os = "android")]
const ANDROID_TAILSCALE_WRITER_LIMIT: &str = "androidTailscaleWriterLimit";
#[cfg(target_os = "android")]
const CORE_ANDROID_TAILSCALE_CAPACITY: &str = "ANDROID_TAILSCALE_RUNTIME_CAPACITY";

/// Keeps the unsettled-receipt poll count exact across every task exit.
struct UnsettledPoll(Arc<ProxyRuntime>);

impl Drop for UnsettledPoll {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.runtime_config_apply.lock() {
            state.unsettled_polls = state.unsettled_polls.saturating_sub(1);
        }
    }
}

/// A retirement watch that ends without DRAINED leaves its removals at
/// `Retiring{Unknown}`: only a Stop proof clears them (I3).
struct RetirementWatch(Arc<ProxyRuntime>, Option<TailscaleRuntimeClaim>);

impl Drop for RetirementWatch {
    fn drop(&mut self) {
        self.0
            .observe_tailscale_retirement(self.1.as_ref(), "UNKNOWN");
    }
}

impl ProxyRuntime {
    /// Admission of a connected apply's Tailscale adds and removals.
    /// `Ok(None)` keeps the previous behavior on unsupported cores.
    fn reserve_runtime_tailscale(
        &self,
        accepted: &SingBoxConfig,
        candidate: &SingBoxConfig,
        capabilities: &daemon::RuntimeCapabilities,
        generation: u64,
        #[cfg(target_os = "android")] android_writer: Option<&AndroidRuntimeWriterAdmission>,
    ) -> Result<Option<TailscaleRuntimeClaim>, TailscaleAdmission> {
        const RESTART: &str = "tailscaleStateScopeRequiresRestart";
        if !DESKTOP_TAILSCALE_HOT && !cfg!(any(target_os = "ios", target_os = "android")) {
            return Ok(None);
        }
        #[cfg(not(any(windows, target_os = "ios")))]
        let _ = capabilities;
        #[cfg(windows)]
        if accepted.polaris_windows_directory.is_none()
            || !capabilities
                .tailscale_hot_features
                .iter()
                .any(|feature| feature == crate::runtime::windows_directory::HOT_CHILD_V2)
        {
            return Ok(None);
        }
        let added: Vec<_> = new_tailscale_state_scopes(accepted, candidate).collect();
        let removed = removed_tailscale_state_scopes(accepted, candidate);
        #[cfg(target_os = "android")]
        if !removed.is_empty() && android_writer.is_none() {
            return Err(TailscaleAdmission::Restart(RESTART));
        }
        #[cfg(target_os = "android")]
        let Some(android_writer) = android_writer
        else {
            return Ok(None);
        };
        if added.is_empty() && removed.is_empty() {
            return Ok(None);
        }
        #[cfg(target_os = "ios")]
        let token = {
            let slot = self
                .ios_ready_session
                .read()
                .map_err(|_| TailscaleAdmission::Decline(Box::new(tailscale_claim_unknown())))?;
            let local = slot.as_ref().and_then(|owner| {
                owner.runtime_ready(generation)?;
                Some(owner.runtime_birth.clone())
            });
            if local.is_some()
                && added
                    .iter()
                    .any(|ep| !ios_tailscale_endpoint_manageable(self.config.dir(), ep))
            {
                return Err(TailscaleAdmission::Decline(Box::new(
                    RuntimeApplyResult::rejected(
                        "tailscaleEndpointNotManageable",
                        "endpoints.tailscale.state_directory",
                    ),
                )));
            }
            if !capabilities
                .tailscale_hot_features
                .iter()
                .any(|feature| feature == "ts-plan-digest-all-v1")
            {
                // Older Core can accept removals too. A connected edit must
                // not bypass the registry's retirement and later Stop proof.
                return Err(TailscaleAdmission::Restart(RESTART));
            }
            // An adopted system session has no local writer birth to extend.
            if matches!(local, Some(None)) {
                return Err(TailscaleAdmission::Restart(RESTART));
            }
            local.flatten().ok_or_else(|| {
                TailscaleAdmission::Decline(Box::new(RuntimeApplyResult::status("rejected")))
            })?
        };
        // An in-place directory identity change must not reopen the old writer.
        let mut ids = Vec::with_capacity(added.len() + removed.len());
        for endpoint in &added {
            match tailscale_node_id(endpoint) {
                Some(id) if !removed.contains(&id) => {
                    ids.push(id);
                }
                _ => return Err(TailscaleAdmission::Restart(RESTART)),
            }
        }
        ids.extend(removed.iter().cloned());
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        let Some(token) = self.main_token_for_stop().ok().flatten() else {
            // Without a registered birth nothing can fence an added writer;
            // a removal alone keeps its existing kernel-only handling.
            return if added.is_empty() {
                Ok(None)
            } else {
                Err(TailscaleAdmission::Restart(RESTART))
            };
        };
        let Some(gate) = self.mesh.try_tailscale_state_gate() else {
            return Err(TailscaleAdmission::Decline(Box::new(tailscale_deferred(
                BusyReason::StateBusy,
                &ids,
            ))));
        };
        #[cfg(target_os = "android")]
        let token = android_writer.token.clone();
        #[cfg(target_os = "android")]
        if !self.android_main_token.lock().is_ok_and(|slot| {
            slot.as_ref()
                .is_some_and(|owner| android_writer.owns(owner))
        }) || self.gate.try_idle_generation() != Some(generation)
        {
            return Err(TailscaleAdmission::Decline(Box::new(
                tailscale_claim_unknown(),
            )));
        }
        let Ok(values) = added
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()
        else {
            return Err(TailscaleAdmission::Decline(Box::new(
                RuntimeApplyResult::status("rejected"),
            )));
        };
        let txn = TxnKey {
            transaction_id: uuid::Uuid::new_v4().to_string(),
            generation,
        };
        match self
            .mesh
            .reserve_tailscale_runtime(&gate, &token, txn, &values, &removed)
        {
            Ok(guard) => Ok(Some(Arc::new(std::sync::Mutex::new(guard)))),
            // Nobody polls that receipt any more: settle it by rebuilding.
            Err(ClaimError::Busy(BusyReason::ApplyInFlight))
                if self.tailscale_apply_abandoned(&ids) =>
            {
                Err(TailscaleAdmission::Restart("tailscaleApplyUnconfirmed"))
            }
            Err(ClaimError::Busy(reason)) => Err(TailscaleAdmission::Decline(Box::new(
                tailscale_deferred(reason, &ids),
            ))),
            Err(ClaimError::RetirementUnknown) => {
                Err(TailscaleAdmission::Restart("tailscaleRetirementUnknown"))
            }
            // Conservative: a changed identity keeps the pre-A2 restart.
            Err(ClaimError::IdentityMismatch | ClaimError::Invalid(_)) => {
                Err(TailscaleAdmission::Restart(RESTART))
            }
            Err(ClaimError::TokenMismatch) => Err(TailscaleAdmission::Decline(Box::new(
                tailscale_claim_unknown(),
            ))),
        }
    }

    fn tailscale_apply_abandoned(&self, ids: &[String]) -> bool {
        let polling = self
            .runtime_config_apply
            .lock()
            .map_or(true, |state| state.unsettled_polls > 0);
        !polling
            && ids.iter().any(|id| {
                self.mesh.tailscale_main_entry_state(id) == Some(ClaimStateKind::Unconfirmed)
            })
    }

    fn arm_tailscale_claim(&self, pending: &PendingOperation) -> bool {
        let Some(claim) = &pending.tailscale_claim else {
            #[cfg(target_os = "ios")]
            if let Ok(slot) = self.ios_ready_session.read() {
                if let Some(ready) = slot
                    .as_ref()
                    .and_then(|owner| owner.runtime_ready(pending.generation))
                {
                    return ready
                        .record_runtime_plan(&pending.plan.candidate_digest)
                        .is_ok();
                }
            }
            return true;
        };
        #[cfg(target_os = "ios")]
        {
            // Stop holds this same gate while capturing and retiring the census.
            let Some(_gate) = self.mesh.try_tailscale_state_gate() else {
                return false;
            };
            // Session readers take the generation first; the reverse order deadlocks.
            self.gate
                .with_current_generation(pending.generation, |_| {
                    let Ok(mut slot) = self.ios_ready_session.write() else {
                        return false;
                    };
                    let Some(owner) = slot.as_mut() else {
                        return false;
                    };
                    let Some(ready) = owner.runtime_ready(pending.generation) else {
                        return false;
                    };
                    let Ok(mut guard) = claim.lock() else {
                        return false;
                    };
                    if ready
                        .record_runtime_plan(&pending.plan.candidate_digest)
                        .is_err()
                        || self.mesh.arm_tailscale_runtime(&mut guard).is_err()
                    {
                        return false;
                    }
                    if guard.adds_writers() && owner.main_token.is_none() {
                        owner.main_token = Some(guard.token().clone());
                    }
                    true
                })
                .unwrap_or(false)
        }
        #[cfg(target_os = "android")]
        {
            let Some(admission) = &pending.android_runtime_writer else {
                return false;
            };
            let Some(_gate) = self.mesh.try_tailscale_state_gate() else {
                return false;
            };
            let Ok(mut slot) = self.android_main_token.lock() else {
                return false;
            };
            let Some(owner) = slot.as_mut().filter(|owner| admission.owns(owner)) else {
                return false;
            };
            let Ok(mut guard) = claim.lock() else {
                return false;
            };
            if self.gate.try_idle_generation() != Some(pending.generation)
                || self.mesh.arm_tailscale_runtime(&mut guard).is_err()
            {
                return false;
            }
            owner.birth.main_token = Some(admission.token.clone());
            true
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            claim
                .lock()
                .is_ok_and(|mut guard| self.mesh.arm_tailscale_runtime(&mut guard).is_ok())
        }
    }

    fn settle_tailscale_claim(&self, pending: &PendingOperation, outcome: Settle) {
        if let Some(guard) = pending
            .tailscale_claim
            .as_ref()
            .and_then(|claim| claim.lock().ok())
        {
            self.mesh.settle_tailscale_runtime(&guard, outcome);
        }
    }

    fn observe_tailscale_retirement(
        &self,
        claim: Option<&TailscaleRuntimeClaim>,
        retirement: &str,
    ) {
        let drain = match retirement {
            "PENDING" | "DRAINING" => return,
            "DRAINED" => Drain::Drained,
            _ => Drain::Unknown,
        };
        if let Some(guard) = claim.and_then(|claim| claim.lock().ok()) {
            self.mesh.observe_tailscale_runtime_drain(&guard, drain);
        }
    }

    #[cfg(target_os = "android")]
    async fn acknowledge_android_tailscale_retirement(
        &self,
        writers: &[Arc<super::android_bridge::tailscale_store::RuntimeMainWriter>],
        retirement: &str,
    ) -> bool {
        if retirement != "DRAINED" {
            return true;
        }
        for writer in writers {
            if writer.acknowledge_retirement().await.is_err() {
                return false;
            }
        }
        true
    }

    /// Replay the exact saved edit once its nodes are ready, or at the wait
    /// bound. A newer save or selector intent supersedes it.
    fn schedule_tailscale_replay(
        self: &Arc<Self>,
        result: &mut RuntimeApplyResult,
        owner: StagedSaveOwner,
        auto_rebuild: bool,
    ) {
        if result.status != "deferred" {
            return;
        }
        let limit = match result.reasons.first().map(|reason| reason.code) {
            Some("tailscaleRetirementPending") => None,
            Some("tailscaleLoginInFlight") => Some(Duration::from_secs(300)),
            _ => Some(Duration::from_secs(60)),
        };
        let ids: Vec<String> = result
            .reasons
            .iter()
            .filter_map(|reason| reason.path.strip_prefix(TAILSCALE_REASON_PATH))
            .map(str::to_owned)
            .collect();
        let Ok(ticket) = self.runtime_config_apply.lock().map(|mut state| {
            state.tailscale_replay = state.tailscale_replay.wrapping_add(1);
            state.failed_tailscale_replay = None;
            state.tailscale_replay
        }) else {
            return;
        };
        result.tailscale_replay = Some(ticket);
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let started = Instant::now();
            let mut notice = Instant::now();
            let is_current = || {
                owner.is_current(&me)
                    && me.core_running()
                    && me
                        .runtime_config_apply
                        .lock()
                        .is_ok_and(|state| state.tailscale_replay == ticket)
            };
            let result = loop {
                tokio::select! {
                    _ = me.gen_changed.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                if !is_current() {
                    return;
                }
                let blocked = me.mesh.try_tailscale_state_gate().is_none()
                    || ids
                        .iter()
                        .any(|id| me.mesh.tailscale_runtime_add_blocked(id));
                let expired = limit.is_some_and(|limit| started.elapsed() >= limit);
                if !blocked || expired {
                    let _serial = me.switch_serial.lock().await;
                    if !is_current() {
                        return;
                    }
                    let Ok(saved) = me.config.current() else {
                        return;
                    };
                    let result = Box::pin(me.apply_runtime_candidate_with_policy(
                        saved,
                        None,
                        Some(owner),
                        true,
                        auto_rebuild,
                        RuntimeApplyRejectionFeedback::None,
                    ))
                    .await;
                    if let Some(transaction) = result.transaction_id.as_ref() {
                        // The Apply poll takes the same serial lock before reading this receipt.
                        if let Ok(mut state) = me.runtime_config_apply.lock() {
                            if let Some(pending) = state
                                .pending
                                .as_mut()
                                .filter(|pending| pending.plan.transaction_id == *transaction)
                            {
                                pending.tailscale_replay = Some(ticket);
                            }
                        }
                    }
                    if result.status != "deferred" || expired {
                        break result;
                    }
                }
                if notice.elapsed() >= Duration::from_secs(30) {
                    notice = Instant::now();
                    me.push_pending_changes();
                }
            };
            let result = if auto_rebuild {
                Box::pin(me.apply_required_restart_from(
                    result,
                    Some(TailscaleRebuildOrigin::Replay(ticket)),
                ))
                .await
            } else {
                result
            };
            if !matches!(
                result.status,
                "hotApplied" | "applied" | "unconfirmed" | "hotDurabilityPending"
            ) {
                if let Ok(mut state) = me.runtime_config_apply.lock() {
                    if state.tailscale_replay == ticket {
                        state.failed_tailscale_replay = Some(owner);
                    }
                }
                me.runtime_apply_events.send_modify(|_| {});
            }
            log::info!(
                "deferred Tailscale apply replayed: status={} reasons={:?}",
                result.status,
                result.reasons
            );
        });
    }
}

fn tailscale_claim_unknown() -> RuntimeApplyResult {
    let mut result = RuntimeApplyResult::status("unconfirmed");
    result.reasons.push(RuntimeApplyReason {
        code: "tailscaleClaimUnknown",
        path: "endpoints.tailscale".into(),
    });
    result
}

#[derive(Clone)]
pub(super) struct RuntimeConfigBaseline {
    management: Option<ApiEndpoint>,
    control: Option<Arc<SingBoxApiClient>>,
    api_epoch: Arc<ApiRelayEpoch>,
    dashboard_enabled: bool,
    api_saved_projection: Option<api_handoff::ApiSavedProjection>,
    api_handed_off: bool,
    pub(super) api_log_handoff: Option<super::core_log::CoreLogHandoff>,
    pub(super) generation: u64,
    committed_transaction: Option<String>,
    pub(super) observed_active: Option<daemon::RuntimeIdentity>,
    pool_observed_revision: u64,
    pub(super) observed_control_revision: u64,
    pub(super) pairing: RuntimePairing,
    physical_route_config: UserConfig,
    protected_physical_root: Option<Arc<ProtectedPhysicalRoot>>,
    deps: GenerateConfigDeps,
    rule_resource_paths: Arc<BTreeSet<PathBuf>>,
    rejected_rule_sources: Arc<[RejectedRuleSource]>,
    pub(super) generated: SingBoxConfig,
    // Keep the declarations with the same generated config through hot commits.
    diagnostic_secret_keys: BTreeSet<String>,
    android_mesh_id: Option<String>,
}

fn rule_resource_paths(config: &UserConfig, deps: &GenerateConfigDeps) -> Arc<BTreeSet<PathBuf>> {
    let legacy_resolution = config.config_schema_version.unwrap_or(0) < 4;
    let traffic = config.effective_traffic_rules().iter().filter(|rule| {
        config.proxy_mode == ProxyMode::Smart && rule.route_action().is_some()
            || (legacy_resolution
                && rule.effects.as_ref().is_some_and(|effects| {
                    effects.route.as_ref().is_some_and(|route| {
                        route.enabled && route.destination_resolution.is_some()
                    })
                }))
    });
    let dns = config
        .effective_dns_rules()
        .iter()
        .filter(|rule| rule.dns_effect().is_some());
    let mut paths = BTreeSet::new();
    for condition in traffic
        .chain(dns)
        .filter(|rule| rule.enabled)
        .flat_map(rule_conditions)
    {
        for id in condition.resource_ids() {
            if let Some((_, file)) = resolve_builtin_rule_set_ref_meta(id) {
                paths.insert(Path::new(&deps.runtime_rules_dir).join(file));
            } else if let Some(resource) = config.rule_resources.iter().find(|item| item.id == id) {
                paths.insert(registered_rule_resource_path(deps, &resource.file_name));
            }
        }
    }
    for tag in crate::runtime::geo_seed::required_builtin_rule_tags(config) {
        if let Some(builtin) = find_builtin(&tag) {
            paths.insert(Path::new(&deps.runtime_rules_dir).join(builtin.file_name));
        }
    }
    Arc::new(paths)
}

fn registered_rule_resource_path(deps: &GenerateConfigDeps, file_name: &str) -> PathBuf {
    // Match the builders' directory-prefixed path even for legacy file names
    // containing a leading separator.
    PathBuf::from(format!("{}/{file_name}", deps.rule_resources_path))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RuleResourceStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(not(unix))]
    created: Option<std::time::SystemTime>,
}

impl RuleResourceStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok().filter(std::fs::Metadata::is_file)?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
            #[cfg(not(unix))]
            created: metadata.created().ok(),
        })
    }
}

type ObservedRuleResources = BTreeMap<PathBuf, Option<RuleResourceStamp>>;

fn observe_rule_resources(paths: &BTreeSet<PathBuf>) -> ObservedRuleResources {
    paths
        .iter()
        .map(|path| (path.clone(), RuleResourceStamp::read(path)))
        .collect()
}

#[derive(Clone, Copy)]
enum RuleSourceRecovery<'a> {
    Disabled,
    WindowsTailnet,
    Observed(&'a ObservedRuleResources),
    BuiltinRepair(&'a ObservedRuleResources, &'a [String]),
    Retry(
        &'a ObservedRuleResources,
        &'a [RejectedRuleSource],
        &'a [Outbound],
    ),
}

#[derive(Clone)]
pub(super) struct RejectedRuleSource {
    id: String,
    path: PathBuf,
    format: polaris_config_engine::user_config::rule::RuleResourceFormat,
    stamp: Option<RuleResourceStamp>,
    active: daemon::RuntimeIdentity,
    control_revision: u64,
}

impl RejectedRuleSource {
    fn same_file(&self) -> bool {
        RuleResourceStamp::read(&self.path) == self.stamp
    }

    fn registered(
        config: &UserConfig,
        deps: &GenerateConfigDeps,
        id: &str,
        path: &Path,
        format: polaris_config_engine::user_config::rule::RuleResourceFormat,
    ) -> bool {
        if let Some(builtin) = find_builtin(id) {
            return format == RuleResourceFormat::Binary
                && path == Path::new(&deps.runtime_rules_dir).join(builtin.file_name);
        }
        let mut entries = config.rule_resources.iter().filter(|entry| entry.id == id);
        entries.next().is_some_and(|entry| {
            entries.next().is_none()
                && path.is_absolute()
                && registered_rule_resource_path(deps, &entry.file_name) == path
                && entry.format == format
        })
    }

    fn current_sources(
        accepted: &[Self],
        config: &UserConfig,
        deps: &GenerateConfigDeps,
    ) -> Vec<Self> {
        accepted
            .iter()
            .filter(|source| {
                Self::registered(config, deps, &source.id, &source.path, source.format)
                    && source.same_file()
            })
            .cloned()
            .collect()
    }

    /// The generator checks built-in files through a plain `fn`, so a built-in
    /// Core rejected is marked unusable on this thread for one generation.
    pub(super) fn isolating_builtins<T>(
        deps: &GenerateConfigDeps,
        isolated: Vec<PathBuf>,
        generate: impl FnOnce(&GenerateConfigDeps) -> T,
    ) -> T {
        type Isolation = Option<(fn(&str) -> bool, Vec<PathBuf>)>;
        thread_local!(static ISOLATED: std::cell::RefCell<Isolation> = const { std::cell::RefCell::new(None) });
        fn usable(path: &str) -> bool {
            ISOLATED.with_borrow(|isolation| {
                isolation.as_ref().is_some_and(|(usable, files)| {
                    usable(path) && !files.iter().any(|file| file == Path::new(path))
                })
            })
        }
        if isolated.is_empty() {
            return generate(deps);
        }
        let mut scoped = deps.clone();
        scoped.is_valid_srs_fn = usable;
        ISOLATED.set(Some((deps.is_valid_srs_fn, isolated)));
        let generated = generate(&scoped);
        ISOLATED.set(None);
        generated
    }

    fn project(config: &UserConfig, rejected: &[Self]) -> Option<UserConfig> {
        if rejected.is_empty() {
            return None;
        }
        let mut projected = config.clone();
        for rule in projected
            .custom_rules
            .iter_mut()
            .chain(projected.policy_rules.iter_mut().flatten())
            .chain(projected.traffic_rules.iter_mut().flatten())
            .chain(projected.dns_rules.iter_mut().flatten())
        {
            if rule_conditions(rule).into_iter().any(|condition| {
                condition
                    .resource_ids()
                    .any(|id| rejected.iter().any(|source| id == source.id))
            }) {
                rule.enabled = false;
            }
        }
        Some(projected)
    }

    fn from_plan(
        plan: &daemon::RuntimeConfigPlan,
        request: &Value,
        config: &UserConfig,
        accepted: &SingBoxConfig,
        deps: &GenerateConfigDeps,
        observed: &ObservedRuleResources,
    ) -> Option<Self> {
        let [error] = plan.errors.as_slice() else {
            return None;
        };
        if plan.applicable
            || plan.no_op
            || !plan.plan_id.is_empty()
            || !plan.transaction_id.is_empty()
            || plan.candidate_digest.is_empty()
            || !rule_source_impacts_only(plan)
        {
            return None;
        }
        let index = error
            .effective_path
            .strip_prefix("route.rule_set[")?
            .strip_suffix(']')?;
        let ordinal = index.parse::<usize>().ok()?;
        if index != ordinal.to_string() {
            return None;
        }
        let source = request
            .pointer("/route/rule_set")?
            .as_array()?
            .get(ordinal)?;
        if source.get("type")?.as_str()? != "local" {
            return None;
        }
        let tag = source.get("tag")?.as_str()?;
        // A built-in is named by its own tag; registered() pins its canonical file.
        let id = match tag.strip_prefix("local-rs-") {
            Some(id) if resolve_builtin_rule_set_ref_meta(id).is_none() => id,
            None if find_builtin(tag).is_some() => tag,
            _ => return None,
        };
        let source_path = source.get("path")?.as_str()?;
        let path = PathBuf::from(source_path);
        use polaris_config_engine::user_config::rule::RuleResourceFormat;
        let format_name = source.get("format")?.as_str()?;
        let format = match format_name {
            "binary" => RuleResourceFormat::Binary,
            "source" => RuleResourceFormat::Source,
            _ => return None,
        };
        if !Self::registered(config, deps, id, &path, format)
            || !accepted
                .route
                .as_ref()?
                .rule_set
                .as_ref()?
                .iter()
                .any(|entry| {
                    entry.tag == tag
                        && entry.type_field == "local"
                        && entry.path.as_deref() == Some(source_path)
                        && entry.format == format_name
                })
        {
            return None;
        }
        let stamp = *observed.get(&path)?;
        if RuleResourceStamp::read(&path) != stamp {
            return None;
        }
        match error.code.as_str() {
            "INVALID_SOURCE" | "INVALID_SOURCE_VERSION" if stamp.is_some() => {}
            "SOURCE_READ_FAILED"
                if path.metadata().is_err_and(|error| {
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    )
                }) => {}
            _ => return None,
        }
        Some(Self {
            id: id.to_owned(),
            path,
            format,
            stamp,
            active: plan.expected.clone()?,
            control_revision: plan.expected_control_revision,
        })
    }
}

fn rule_source_impact(impact: &daemon::RuntimeImpact) -> bool {
    matches!(
        impact.effective_path.as_str(),
        "route" | "route.rule_set" | "dns"
    ) && !impact.reconnect_required
        && impact.update_class != daemon::RuntimeUpdateClass::RestartRequired as i32
}

fn rule_source_impacts_only(plan: &daemon::RuntimeConfigPlan) -> bool {
    plan.impacts.iter().all(rule_source_impact)
}

impl RuntimeConfigBaseline {
    fn diagnostic_keys(config: &UserConfig) -> BTreeSet<String> {
        config
            .servers
            .iter()
            .filter_map(|node| node.custom_settings.as_ref()?.secret_keys.as_deref())
            .flatten()
            .map(|key| polaris_stats_engine::redact::normalize_key(key))
            .collect()
    }

    #[cfg(any(target_os = "android", target_os = "ios", test))]
    pub(super) fn mobile_tun_for_tailnet_notice(
        &self,
    ) -> Option<(&polaris_config_engine::singbox::Inbound, &str, &[String])> {
        let tun = self
            .generated
            .inbounds
            .iter()
            .find(|inbound| inbound.type_field == "tun" && inbound.auto_route == Some(true))?;
        Some((tun, &self.deps.platform, &self.deps.own_lan_cidrs))
    }

    pub(super) fn dormant_mesh_modes(&self) -> bool {
        self.android_mesh_id.is_some()
            && self
                .generated
                .experimental
                .as_ref()
                .is_some_and(|experimental| experimental.clash_api.is_some())
            && !has_compiled_modes(&self.generated)
    }

    pub(super) fn core_log_relay_enabled(&self, generation: u64) -> bool {
        self.generation == generation
            && !self.api_epoch.is_closed()
            && self.generated.log.disabled != Some(true)
    }

    pub(super) fn core_log_relay_initial_history(&self, generation: u64) -> bool {
        self.generation == generation && !self.api_epoch.is_closed() && !self.api_handed_off
    }
}

fn pool_graph_matches(graph: &str, incarnation: &str, revision: u64) -> bool {
    graph.split_once('/').is_some_and(|(observed, number)| {
        observed == incarnation
            && !number.starts_with('0')
            && number.bytes().all(|byte| byte.is_ascii_digit())
            && number.parse::<u64>() == Ok(revision)
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeApplyReason {
    pub(crate) code: &'static str,
    pub(super) path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeRetirementDebt {
    pub(super) transaction_id: String,
    pub(super) runtime_generation: u64,
    pub(super) selection_intent_generation: u64,
    pub(super) retirement_state: &'static str,
    pub(super) reason: RuntimeApplyReason,
}

fn annotate_native_retirement_debts(
    result: &mut RuntimeApplyResult,
    debts: Vec<NativeRetirementDebt>,
) {
    if debts.is_empty() {
        return;
    }
    result.native_retirements = debts;
    result.pending_apply = true;
    result.ok = false;
    if matches!(
        result.status,
        "hotApplied" | "hotDurabilityPending" | "applied" | "nativeCleanupUnknown"
    ) {
        result.status = "nativeCleanupUnknown";
    }
    if !result
        .reasons
        .iter()
        .any(|reason| reason.code == "LISTENER_RETIREMENT_FAILED" && reason.path == "inbounds")
    {
        result.reasons.push(RuntimeApplyReason {
            code: "LISTENER_RETIREMENT_FAILED",
            path: "inbounds".into(),
        });
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeApplyResult {
    pub status: &'static str,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apply_id: Option<u64>,
    // Only the accepted restart claim can attach this pre-restart generation.
    // Keep it off the legacy wire; runtimeGeneration has a different meaning.
    #[serde(skip)]
    pub(super) scheduled_restart_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_intent_generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_confirmation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact_confirmation: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub core_impacts: Vec<RuntimeImpactPreview>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub host_effect_previews: Vec<host_effects::HostEffectPreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_execution_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub host_effects: Vec<host_effects::HostEffectResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configuration_durable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persistence_retryable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persistence_transaction_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retirement_state: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub native_retirements: Vec<NativeRetirementDebt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persistence_mode: Option<String>,
    /// The backend accepted a required restart; `reasons` keeps its cause.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto_rebuilt: bool,
    #[serde(skip)]
    tracked_selection_pending: bool,
    #[serde(skip)]
    tailscale_replay: Option<u64>,
    #[serde(skip)]
    rejected_selection_revision: Option<u64>,
    pub reasons: Vec<RuntimeApplyReason>,
    pub pending_apply: bool,
    pub restart_required: bool,
}
impl RuntimeApplyResult {
    fn plan_precondition_rejected(&self) -> bool {
        self.status == "rejected"
            && self
                .reasons
                .iter()
                .any(|reason| reason.code == PLAN_PRECONDITION_CHANGED)
    }

    pub(crate) fn durability_pending(&self) -> bool {
        self.status == "hotDurabilityPending"
            || (self.core_state == Some("committed") && self.configuration_durable == Some(false))
    }

    pub(crate) fn awaits_app_durability(&self) -> bool {
        self.status == "hotDurabilityPending"
            && self.persistence_mode.as_deref() == Some("app_authoritative_regeneration")
    }

    pub(super) fn status(status: &'static str) -> Self {
        Self {
            status,
            ok: matches!(status, "hotApplied" | "hotDurabilityPending" | "applied"),
            apply_id: None,
            scheduled_restart_generation: None,
            transaction_id: None,
            runtime_generation: None,
            selection_intent_generation: None,
            restart_confirmation: None,
            impact_confirmation: None,
            core_impacts: vec![],
            host_effect_previews: vec![],
            host_execution_id: None,
            host_effects: vec![],
            core_state: None,
            configuration_durable: None,
            persistence_retryable: None,
            persistence_transaction_id: None,
            retirement_state: None,
            native_retirements: vec![],
            persistence_mode: None,
            auto_rebuilt: false,
            tracked_selection_pending: false,
            tailscale_replay: None,
            rejected_selection_revision: None,
            reasons: vec![],
            pending_apply: !matches!(status, "hotApplied" | "hotDurabilityPending" | "skipped"),
            restart_required: status == "restartRequired",
        }
    }

    fn rejected(code: &'static str, path: &'static str) -> Self {
        let mut result = Self::status("rejected");
        result.reasons.push(RuntimeApplyReason {
            code,
            path: path.into(),
        });
        result
    }

    fn rejected_plan(errors: &[daemon::RuntimePlanError]) -> Self {
        // Core paths outside this fixed vocabulary may contain user-chosen identifiers.
        const FIELDS: &[(&str, &str)] = &[
            ("SOURCE_PREPARATION_FAILED", "route.rule_set"),
            ("INVALID_SELECTOR_INTENT", "outbounds"),
            ("STALE_SELECTION", "outbounds"),
            ("INVALID_DEPENDENCY_GRAPH", "inbounds"),
            ("CERTIFICATE_PREFLIGHT_FAILED", "certificate_providers"),
            ("ENDPOINT_PREFLIGHT_FAILED", "endpoints"),
        ];
        let mut result = Self::status("rejected");
        for &(code, path) in FIELDS {
            if errors
                .iter()
                .any(|e| e.code == code && e.effective_path == path)
            {
                result.reasons.push(RuntimeApplyReason {
                    code,
                    path: path.into(),
                });
            }
        }
        result
    }

    fn record_tun_rollback(&mut self, errors: &[daemon::RuntimePlanError]) {
        for code in ["TUN_RESTORATION_INCOMPLETE", "TUN_SESSIONS_RESET"] {
            if errors
                .iter()
                .any(|error| error.code == code && error.effective_path == "inbounds")
            {
                self.reasons.push(RuntimeApplyReason {
                    code,
                    path: "inbounds".into(),
                });
            }
        }
    }

    fn restart_required(code: &'static str, mut paths: Vec<String>) -> Self {
        log::info!("runtime restart required: code={code} paths={paths:?}");
        if paths.is_empty() {
            paths.push(String::new());
        }
        let mut result = Self::status("restartRequired");
        result.reasons = paths
            .into_iter()
            .map(|path| RuntimeApplyReason { code, path })
            .collect();
        result
    }
}

fn runtime_pairing_mismatch() -> RuntimeApplyResult {
    let mut result = RuntimeApplyResult::status("unconfirmed");
    result.reasons.push(RuntimeApplyReason {
        code: "CORE_BUNDLE_MISMATCH",
        path: "runtime.protocol".into(),
    });
    result
}

async fn paired_runtime_capabilities(
    client: &SingBoxApiClient,
    pairing: &RuntimePairing,
) -> Result<daemon::RuntimeCapabilities, Box<RuntimeApplyResult>> {
    match client.get_runtime_capabilities().await {
        Ok(value) if runtime_pairing_matches(pairing, &value) => Ok(value),
        Ok(_) => Err(Box::new(runtime_pairing_mismatch())),
        Err(_) => Err(Box::new(RuntimeApplyResult::status("unconfirmed"))),
    }
}

/// How long a subscription fetch waits for an in-progress switch before it gives up on proving
/// its egress.
const SUBSCRIPTION_EGRESS_LOCK_WAIT: Duration = Duration::from_millis(500);

/// Proof that a forced-proxy subscription fetch leaves through a proxy node of one exact running
/// graph. Equal tokens mean no restart, no egress write and no graph publication in between.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SubscriptionEgress {
    generation: u64,
    pid: u32,
    start_time: Option<u64>,
    port: u16,
    selector_epoch: u64,
    observed_active: Option<daemon::RuntimeIdentity>,
}

impl SubscriptionEgress {
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    pub(crate) fn selector_epoch(&self) -> u64 {
        self.selector_epoch
    }
}

/// Running-core facts behind [`SubscriptionEgress`], read together by one caller.
pub(super) struct SubscriptionEgressFacts<'a> {
    pub(super) running: bool,
    pub(super) generation: u64,
    pub(super) pid: u32,
    pub(super) start_time: Option<u64>,
    pub(super) port: u16,
    pub(super) login_fallback_engaged: bool,
    pub(super) reconcile_required: bool,
    /// This generation's `proxy-selector` was written to App's selection and read back.
    pub(super) selector_calibrated: bool,
    /// The last runtime graph is published and its baseline belongs to `generation`.
    pub(super) graph_published: bool,
    /// The published graph compiles both mesh modes (Android dual mode).
    pub(super) dual_mode_graph: bool,
    pub(super) observed_active: Option<daemon::RuntimeIdentity>,
    pub(super) selector_epoch: Option<u64>,
    /// The config the running graph was generated from.
    pub(super) startup: Option<&'a UserConfig>,
    /// The running selection, refreshed by every hot switch.
    pub(super) current: Option<&'a UserConfig>,
}

pub(super) fn subscription_egress_from(
    facts: SubscriptionEgressFacts<'_>,
) -> Option<SubscriptionEgress> {
    let (startup, current) = (facts.startup?, facts.current?);
    // The generated route pins the selector only if these held when the graph was built. Mesh
    // fallback is judged on the current selection: an Android dual-mode graph moves it by clash
    // mode without regenerating. Elsewhere a fallback flip restarts the core, but the reconcile
    // path moves `current` without that check, so the startup graph is judged as well.
    let route_pins_selector = startup.proxy_mode != ProxyMode::Direct
        && !is_block_selection(startup.effective_selected_server_id())
        && !startup.servers.is_empty()
        && (facts.dual_mode_graph || !mesh_selected_exit_falls_back_to_direct(startup));
    let proven = facts.running
        && facts.port != 0
        && !facts.login_fallback_engaged
        && !facts.reconcile_required
        && facts.selector_calibrated
        && facts.graph_published
        && route_pins_selector
        && subscription_update_route_uses_proxy(current);
    proven.then_some(SubscriptionEgress {
        generation: facts.generation,
        pid: facts.pid,
        start_time: facts.start_time,
        port: facts.port,
        selector_epoch: facts.selector_epoch?,
        observed_active: facts.observed_active,
    })
}

impl ProxyRuntime {
    /// Witness the subscription egress after any switch in progress settles. A switch that holds
    /// the lock past the bound yields `None`, which forced-proxy callers reject.
    pub(crate) async fn subscription_egress(&self) -> Option<SubscriptionEgress> {
        let generation = self.gate.generation();
        let _switch = tokio::time::timeout(SUBSCRIPTION_EGRESS_LOCK_WAIT, async {
            tokio::select! {
                biased;
                () = self.wait_for_main_generation_change(generation) => None,
                guard = self.switch_serial.lock() => Some(guard),
            }
        })
        .await
        .ok()
        .flatten()?;
        self.subscription_egress_now()
    }

    /// Lock-free recheck: every egress writer moves the fence epoch before its RPC.
    pub(crate) fn subscription_egress_still(&self, egress: &SubscriptionEgress) -> bool {
        self.subscription_egress_now().as_ref() == Some(egress)
    }

    fn subscription_egress_now(&self) -> Option<SubscriptionEgress> {
        // Epoch first: a write that starts after it is caught by the next comparison.
        let selector_epoch = SELECTOR_WRITE_FENCE.stable_epoch();
        let generation = self.gate.generation();
        let status = self.status();
        let typed = |config: Option<Value>| {
            config.and_then(|config| serde_json::from_value::<UserConfig>(config).ok())
        };
        let startup = typed(self.running_config_snapshot());
        let current = typed(self.current_config_snapshot());
        let baseline_facts = self
            .runtime_config_baseline
            .read()
            .ok()
            .and_then(|baseline| {
                baseline
                    .as_ref()
                    .filter(|baseline| baseline.generation == generation)
                    .map(|baseline| {
                        (
                            baseline.observed_active.clone(),
                            has_compiled_modes(&baseline.generated),
                        )
                    })
            });
        subscription_egress_from(SubscriptionEgressFacts {
            running: status.running && status.main_generation == generation,
            generation,
            pid: status.pid,
            start_time: status.start_time,
            port: status.subscription_update_in_port,
            login_fallback_engaged: self.login_fallback_engaged(),
            reconcile_required: self.selector_reconcile.is_required(),
            selector_calibrated: self.selector_reconcile.is_calibrated(generation),
            graph_published: baseline_facts.is_some()
                && self.exit_ip_graph_is_published(generation),
            dual_mode_graph: baseline_facts.as_ref().is_some_and(|(_, dual)| *dual),
            observed_active: baseline_facts.and_then(|(active, _)| active),
            selector_epoch,
            startup: startup.as_ref(),
            current: current.as_ref(),
        })
    }
}

impl ProxyRuntime {
    pub(crate) fn exit_ip_http_route(&self, generation: u64) -> Option<ExitIpHttpRoute> {
        let _switch = self.switch_serial.try_lock().ok()?;
        let intent = self.selector_reconcile.intent_generation();
        self.with_runtime_candidate_claim(false, generation, intent, || {
            self.snapshot_exit_ip_http_route(generation, intent)
        })
        .ok()?
    }

    /// The caller owns the HTTP probe budget and cancels superseded tickets.
    pub(crate) async fn wait_for_exit_ip_http_route(
        &self,
        generation: u64,
    ) -> Option<(ExitIpHttpRoute, Option<Value>)> {
        let intent = self.selector_reconcile.intent_generation();
        if !self.selector_operation_is_current(generation, intent) {
            return None;
        }
        let _switch = tokio::select! {
            biased;
            () = self.wait_for_main_generation_change(generation) => return None,
            guard = self.switch_serial.lock() => guard,
        };
        self.with_runtime_candidate_claim(false, generation, intent, || {
            let route = self.snapshot_exit_ip_http_route(generation, intent)?;
            // Capture the running config before another switch can acquire the lock.
            Some((route, self.current_config_snapshot()))
        })
        .ok()?
    }

    pub(crate) fn with_exit_ip_http_route<T>(
        &self,
        route: &ExitIpHttpRoute,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        let _switch = self.switch_serial.try_lock().ok()?;
        self.with_runtime_candidate_claim(false, route.generation, route.intent, || {
            (self
                .snapshot_exit_ip_http_route(route.generation, route.intent)
                .as_ref()
                == Some(route))
            .then(commit)
        })
        .ok()?
    }

    fn snapshot_exit_ip_http_route(&self, generation: u64, intent: u64) -> Option<ExitIpHttpRoute> {
        if !self.core_running()
            || self.selector_reconcile.is_required()
            || self.login_fallback_engaged()
            || !self.exit_ip_graph_is_published(generation)
        {
            return None;
        }
        let snapshot = self.switch_snapshot.read().ok()?;
        let snapshot = snapshot.as_ref()?;
        // The mixed listener follows user routing rules. The probe listener is
        // pinned to the selected egress before those rules can match.
        let proxy =
            select_local_http_proxy(0, snapshot.probe_proxy_port, snapshot.loopback_auth.clone())?;
        let baseline = self.runtime_config_baseline.read().ok()?;
        let baseline = baseline
            .as_ref()
            .filter(|baseline| baseline.generation == generation)?;
        Some(ExitIpHttpRoute {
            proxy,
            generation,
            intent,
            active: baseline.observed_active.clone(),
            control_revision: baseline.observed_control_revision,
        })
    }

    fn exit_ip_graph_is_published(&self, generation: u64) -> bool {
        // Core can advance the graph before App publishes its receipt. Guard
        // this gap as well as changes to the last published graph identity.
        self.runtime_config_apply.try_lock().is_ok_and(|state| {
            state
                .pending
                .as_ref()
                .is_none_or(|pending| pending.generation != generation || pending.published)
        })
    }

    fn pool_baseline_ready(&self, generation: u64) -> bool {
        self.gate.generation() == generation
            && self.core_running()
            && self.exit_ip_graph_is_published(generation)
    }

    fn with_pool_baseline<T>(
        &self,
        generation: u64,
        read: impl FnOnce(&RuntimeConfigBaseline, &str, u64) -> Option<T>,
    ) -> Option<T> {
        if !self.pool_baseline_ready(generation) {
            return None;
        }
        let baseline = self.runtime_config_baseline.try_read().ok()?;
        let baseline = baseline
            .as_ref()
            .filter(|baseline| baseline.generation == generation)?;
        let active = baseline.observed_active.as_ref()?;
        read(baseline, &active.incarnation, active.applied_revision)
    }

    /// The App graph identity must be captured before taking the slot membership
    /// and fingerprints from the published snapshot.
    pub(crate) fn published_pool_graph(&self, generation: u64) -> Option<Arc<str>> {
        self.with_pool_baseline(generation, |_, incarnation, revision| {
            crate::commands::speedtest::pool_graph(incarnation, revision)
        })
    }

    pub(crate) fn current_pool_graph(&self, generation: u64) -> Option<Arc<str>> {
        self.with_pool_baseline(generation, |baseline, incarnation, revision| {
            crate::commands::speedtest::pool_graph(
                incarnation,
                revision.max(baseline.pool_observed_revision),
            )
        })
    }

    pub(crate) fn pool_graph_is_current(&self, generation: u64, graph: &str) -> bool {
        self.with_pool_baseline(generation, |baseline, incarnation, revision| {
            Some(pool_graph_matches(
                graph,
                incarnation,
                revision.max(baseline.pool_observed_revision),
            ))
        })
        .unwrap_or(false)
    }

    /// A native rule/root source refresh may advance Core's revision without
    /// changing the App's canonical configuration or its probe target snapshot.
    pub(crate) fn admit_pool_graph(
        &self,
        generation: u64,
        publication: &str,
        active: &daemon::RuntimeIdentity,
    ) -> bool {
        if !self.pool_baseline_ready(generation) {
            return false;
        }
        let Ok(mut baseline) = self.runtime_config_baseline.try_write() else {
            return false;
        };
        let Some(baseline) = baseline
            .as_mut()
            .filter(|baseline| baseline.generation == generation)
        else {
            return false;
        };
        let Some(published) = baseline.observed_active.as_ref() else {
            return false;
        };
        if !pool_graph_matches(
            publication,
            &published.incarnation,
            published.applied_revision,
        ) || active.incarnation != published.incarnation
            || active.applied_revision
                < published
                    .applied_revision
                    .max(baseline.pool_observed_revision)
            || active.effective_digest != published.effective_digest
        {
            return false;
        }
        baseline.pool_observed_revision = active.applied_revision;
        true
    }

    #[cfg(any(mobile, test))]
    pub(crate) fn pinned_exit_ip_route(&self) -> Option<RuntimeExitIpRoute> {
        let generation = self.gate.try_idle_generation()?;
        let intent = self.selector_reconcile.intent_generation();
        let settle_epoch = self.network_settle.settled_epoch()?;
        let leaf = self.current_exit_ip_leaf()?;
        let route = {
            let baseline = self.runtime_config_baseline.try_read().ok()?;
            let baseline = baseline
                .as_ref()
                .filter(|baseline| baseline.generation == generation)?;
            let control = baseline.control.as_ref()?;
            if baseline.management.as_ref()?.secret.is_empty() {
                return None;
            }
            RuntimeExitIpRoute {
                generation,
                intent,
                settle_epoch,
                leaf,
                #[cfg(mobile)]
                pairing: baseline.pairing.clone(),
                api_epoch: baseline.api_epoch.clone(),
                control: control.clone(),
                baseline_active: baseline.observed_active.clone()?,
                baseline_control_revision: baseline.observed_control_revision,
            }
        };
        self.with_pinned_exit_ip_route(&route, || ())?;
        Some(route)
    }

    #[cfg(any(mobile, test))]
    fn current_exit_ip_leaf(&self) -> Option<ExitIpLeaf> {
        let config = self.current_config.try_read().ok()?;
        let snapshot = self.switch_snapshot.try_read().ok()?;
        pinned_exit_ip_leaf(config.as_ref()?, snapshot.as_ref()?)
    }

    #[cfg(any(mobile, test))]
    pub(crate) fn with_pinned_exit_ip_route<T>(
        &self,
        route: &RuntimeExitIpRoute,
        claim: impl FnOnce() -> T,
    ) -> Option<T> {
        // A switch can own the new intent while the old running route is
        // still published. Match the switch lock order without waiting.
        let _switch = self.switch_serial.try_lock().ok()?;
        self.selector_reconcile.try_with_intent_claim(|intent| {
            let _publication = self.gate.try_lock_generation_publication()?;
            if intent != route.intent
                || self.gate.try_idle_generation() != Some(route.generation)
                || !self.core_running()
                || self.selector_reconcile.is_required()
                || !self.exit_ip_graph_is_published(route.generation)
                || route.api_epoch.is_closed()
                || !route.control.captured_transport_live()
                || self.current_exit_ip_leaf().as_ref() != Some(&route.leaf)
            {
                return None;
            }
            let baseline = self.runtime_config_baseline.try_read().ok()?;
            let baseline = baseline.as_ref()?;
            (baseline.generation == route.generation
                && Arc::ptr_eq(&baseline.api_epoch, &route.api_epoch)
                && baseline
                    .control
                    .as_ref()
                    .is_some_and(|control| Arc::ptr_eq(control, &route.control))
                && baseline.observed_active.as_ref() == Some(&route.baseline_active)
                && baseline.observed_control_revision == route.baseline_control_revision)
                .then(|| {
                    self.network_settle
                        .with_settled_epoch(route.settle_epoch, claim)
                })?
        })?
    }

    #[cfg(mobile)]
    pub(crate) async fn prepare_pinned_exit_ip(
        &self,
        route: &RuntimeExitIpRoute,
        cutoff: Instant,
    ) -> Result<daemon::ProbeExitIpRequest, ExitIpCapabilitiesError> {
        if Instant::now() >= cutoff {
            return Err(ExitIpCapabilitiesError::Deadline);
        }
        let caps = route
            .control
            .get_runtime_capabilities()
            .await
            .map_err(|_| ExitIpCapabilitiesError::Unavailable)?;
        if !runtime_pairing_matches(&route.pairing, &caps)
            || !exit_ip_graph_matches(
                &caps,
                &route.baseline_active,
                route.baseline_control_revision,
            )
        {
            return Err(ExitIpCapabilitiesError::Mismatch);
        }
        Ok(daemon::ProbeExitIpRequest {
            version: EXIT_IP_PROBE_VERSION,
            expected: Some(route.baseline_active.clone()),
            expected_control_revision: caps.control_revision,
            leaf_tag: route.leaf.tag.clone(),
        })
    }

    #[cfg(mobile)]
    pub(crate) async fn probe_pinned_exit_ip(
        &self,
        route: &RuntimeExitIpRoute,
        request: daemon::ProbeExitIpRequest,
        cutoff: Instant,
    ) -> Result<Vec<u8>, ExitIpProbeError> {
        if request.leaf_tag != route.leaf.tag
            || self.with_pinned_exit_ip_route(route, || ()).is_none()
        {
            return Err(ExitIpProbeError::NotAttempted);
        }
        // The final local gate can consume the remaining time. Never give Core
        // a transport budget measured before that guard or past the cutoff.
        let budget = cutoff.saturating_duration_since(Instant::now());
        if budget.is_zero() {
            return Err(ExitIpProbeError::NotAttempted);
        }
        let response = route.control.probe_exit_ip(request.clone(), budget).await?;
        verified_exit_ip_trace(&request, response).ok_or(ExitIpProbeError::Unknown)
    }
}

#[derive(Clone)]
struct RestartChoice {
    token: String,
    candidate: Value,
    saved_revision: u64,
    generation: u64,
    intent: u64,
    running: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct StagedSaveOwner {
    pub(crate) generation: u64,
    pub(crate) intent: u64,
    pub(crate) revision: u64,
}

enum TailscaleRebuildOrigin {
    Replay(u64),
    Transaction { id: String, replay: Option<u64> },
}

struct TailscaleRebuildReceipt {
    owner: StagedSaveOwner,
    origin: TailscaleRebuildOrigin,
    apply_id: u64,
}

#[derive(Default)]
pub(super) struct RuntimeApplyObservation {
    lifecycle: Option<super::ProxyLifecycleEvent>,
    tailscale_rebuild: Option<TailscaleRebuildReceipt>,
}

impl RuntimeApplyObservation {
    pub(super) fn pending_lifecycle(&self) -> Option<&super::ProxyLifecycleEvent> {
        self.lifecycle.as_ref()
    }

    fn tailscale_apply_id(
        &self,
        owner: StagedSaveOwner,
        initial: &RuntimeApplyResult,
    ) -> Option<u64> {
        initial.apply_id.or_else(|| {
            let rebuild = self.tailscale_rebuild.as_ref()?;
            let same_operation = match &rebuild.origin {
                TailscaleRebuildOrigin::Replay(ticket) => initial.tailscale_replay == Some(*ticket),
                TailscaleRebuildOrigin::Transaction { id, replay } => {
                    initial.transaction_id.as_ref() == Some(id)
                        || replay.is_some() && initial.tailscale_replay == *replay
                }
            };
            (rebuild.owner == owner && same_operation).then_some(rebuild.apply_id)
        })
    }

    pub(super) fn publish_lifecycle(&mut self, event: &super::ProxyLifecycleEvent) {
        self.tailscale_rebuild.take_if(|rebuild| {
            event.main_generation > rebuild.owner.generation
                && event.apply_id != Some(rebuild.apply_id)
        });
        self.lifecycle = Some(event.clone());
    }
}

#[cfg(any(desktop, test))]
#[derive(Clone, Copy)]
pub(crate) struct TakeoverApplyOwner {
    pub(crate) saved_revision: u64,
    pub(crate) generation: u64,
    pub(crate) intent: u64,
}

impl StagedSaveOwner {
    pub(crate) fn capture(runtime: &ProxyRuntime, revision: u64) -> Self {
        // Saved revisions order separate graph edits. Keep the current selector
        // intent so a plain Save cannot supersede the startup selector handshake.
        Self {
            generation: runtime.core_generation(),
            intent: runtime.selector_reconcile.intent_generation(),
            revision,
        }
    }

    fn bind_rejection(self, result: &mut RuntimeApplyResult) {
        if result.status == "rejected" {
            result.runtime_generation = Some(self.generation);
            result.selection_intent_generation = Some(self.intent);
        }
    }

    pub(crate) fn is_current(self, runtime: &ProxyRuntime) -> bool {
        runtime.selector_operation_is_current(self.generation, self.intent)
            && runtime.saved_revision_matches(Some(self.revision))
    }
}

pub(crate) enum SavedEditScope {
    Exact,
    RuleRestore(Vec<BackupCategory>),
}

enum StagedSavePolicy {
    Rebuild,
    HotOnly,
    ExactRevision(SavedEditScope),
}

#[derive(Clone, Copy)]
enum HotEditSource {
    Editor,
    Subscription,
    RuleResource,
}

pub(crate) enum HotConfigEditOutcome {
    Saved {
        runtime_apply: Option<Box<RuntimeApplyResult>>,
        revision: u64,
        saved_offline: bool,
    },
    NeedsManual(Vec<RuntimeApplyReason>),
    BlockedByPending,
    Retryable,
    HostOwnershipChanged(Vec<RuntimeApplyReason>),
    Rejected(Vec<RuntimeApplyReason>),
    Conflict,
}

#[derive(Debug, PartialEq, Eq)]
enum RuntimeClaimError {
    Contended,
    Rejected,
}

struct AutomaticConfigEdit<'a> {
    runtime: &'a ProxyRuntime,
    owner: Option<StagedSaveOwner>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AutomaticConfigEditScope {
    Full,
    KeepListenerPorts,
}

impl AutomaticConfigEdit<'_> {
    fn publish(&mut self, owner: StagedSaveOwner, scope: AutomaticConfigEditScope) {
        if let Ok(mut state) = self.runtime.runtime_config_apply.lock() {
            state.automatic_edit = Some((owner, scope));
            self.owner = Some(owner);
        }
    }
}

impl Drop for AutomaticConfigEdit<'_> {
    fn drop(&mut self) {
        let Some(owner) = self.owner else { return };
        if let Ok(mut state) = self.runtime.runtime_config_apply.lock() {
            if state
                .automatic_edit
                .is_some_and(|(current, _)| current == owner)
            {
                state.automatic_edit = None;
            }
        }
        // Drop also handles cancellation after a successful disk write.
        self.runtime.push_pending_changes();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuntimeApplyRejectionFeedback {
    None,
    ConfigBroadcast,
    SelectedExit(ExitSelectionSource),
}

#[derive(Clone)]
struct PendingOperation {
    host_plan: Option<host_effects::HostEffectPlan>,
    api_handoff: Option<Arc<ApiChannelHandoff>>,
    pairing: RuntimePairing,
    desired: Value,
    saved_revision: Option<u64>,
    deletion_scope: Vec<crate::runtime::config::DeferredConfigDeletion>,
    physical_route_config: UserConfig,
    protected_physical_root: Option<Arc<ProtectedPhysicalRoot>>,
    protected_binding_plan: Option<ProtectedBindingPlan>,
    rejected_rule_sources: Arc<[RejectedRuleSource]>,
    #[cfg(target_os = "android")]
    android_runtime_writer: Option<AndroidRuntimeWriterAdmission>,
    generation: u64,
    intent: u64,
    candidate: Value,
    typed: UserConfig,
    generated: SingBoxConfig,
    targets: Arc<BTreeMap<String, String>>,
    deps: GenerateConfigDeps,
    plan: daemon::RuntimeConfigPlan,
    network_canary: Option<polaris_config_engine::builder::network_env::NetworkCanaryPlan>,
    published: bool,
    rejection_feedback: RuntimeApplyRejectionFeedback,
    /// A restart found for a saved revision rebuilds Core instead of staying pending.
    auto_rebuild: bool,
    binding_plan: polaris_platform_events::RuntimeBindingPlan,
    mesh_evidence: super::mesh_route_report::MeshRouteRunEvidence,
    tailnet_suspended_token: Option<u64>,
    tailnet_bindings: BTreeMap<String, super::tailnet_rules::TailnetRouteBinding>,
    tailscale_claim: Option<TailscaleRuntimeClaim>,
    tailscale_replay: Option<u64>,
    /// Selector-first exit from mesh-direct; restored if Core proves the old graph unapplied.
    left_mesh_direct: Option<polaris_config_engine::builder::hotswitch::HotSwitchPlan>,
}

#[cfg(target_os = "android")]
#[derive(Clone)]
struct AndroidRuntimeWriterAdmission {
    birth: super::android_bridge::AndroidRequestBirth,
    token: crate::runtime::tailscale_login_core::MainBirthToken,
    target: super::android_bridge::AndroidExactTarget,
    original: super::android_bridge::tailscale_store::AndroidStoreCustody,
    endpoints: Vec<polaris_config_engine::singbox::Endpoint>,
    retiring: Vec<Arc<super::android_bridge::tailscale_store::RuntimeMainWriter>>,
    staged_sources: Vec<Arc<super::android_rule_assets::AndroidHotTailnetSource>>,
}

#[cfg(target_os = "android")]
impl AndroidRuntimeWriterAdmission {
    fn core_writer_limit(&self, errors: &[daemon::RuntimePlanError]) -> bool {
        errors.iter().any(|error| {
            error.code == CORE_ANDROID_TAILSCALE_CAPACITY
                && error
                    .effective_path
                    .strip_prefix("endpoints.")
                    .is_some_and(|tag| self.endpoints.iter().any(|endpoint| endpoint.tag == tag))
        })
    }

    fn owns(&self, owner: &super::AndroidGlobalCustody) -> bool {
        owner.birth.same(&self.birth)
            && owner.exact_target.as_ref() == Some(&self.target)
            && owner.start_confirmed
            && !owner.stop_only
            && !owner.historic_unknown
            && owner.stop_inflight.is_none()
            && owner
                .birth
                .main_token
                .as_ref()
                .is_none_or(|token| token.same(&self.token))
    }
}

impl PendingOperation {
    fn rejected_rule_sources_are_current(&self) -> bool {
        self.rejected_rule_sources
            .iter()
            .all(RejectedRuleSource::same_file)
    }

    fn staged_save_owner(&self) -> Option<StagedSaveOwner> {
        Some(StagedSaveOwner {
            generation: self.generation,
            intent: self.intent,
            revision: self.saved_revision?,
        })
    }

    fn matches_receipt(&self, receipt: &daemon::RuntimeConfigOperation) -> bool {
        receipt.contract_version == 1
            && receipt.transaction_id == self.plan.transaction_id
            && receipt.candidate_digest == self.plan.candidate_digest
            && receipt.impact_digest == self.plan.impact_digest
            && identity_equal(receipt.before.as_ref(), self.plan.expected.as_ref())
    }

    fn committed_identity<'a>(
        &self,
        receipt: &'a daemon::RuntimeConfigOperation,
    ) -> Option<&'a daemon::RuntimeIdentity> {
        let active = receipt.active.as_ref()?;
        let before = receipt.before.as_ref()?;
        (self.pairing.incarnation.as_deref() == Some(active.incarnation.as_str())
            && active.incarnation == before.incarnation
            && active.effective_digest == self.plan.candidate_digest
            && active.applied_revision >= before.applied_revision
            && receipt.control_revision >= self.plan.expected_control_revision
            && (!self.plan.no_op
                || (identity_equal(Some(active), Some(before))
                    && receipt.control_revision == self.plan.expected_control_revision)))
            .then_some(active)
    }
}

#[derive(Default)]
pub(super) struct RuntimeConfigApplyState {
    kernel: Option<RuntimeKernelReceipt>,
    native_retirements: BTreeMap<String, NativeRetirementObservation>,
    host: host_effects::RuntimeHostState,
    impact: Option<PreparedImpactChoice>,
    restart: Option<RestartChoice>,
    pending: Option<PendingOperation>,
    automatic_edit: Option<(StagedSaveOwner, AutomaticConfigEditScope)>,
    last: Option<RuntimeApplyResult>,
    /// Bounded background reconciles still polling an unsettled receipt.
    unsettled_polls: usize,
    /// Newest deferred Tailscale replay; older waiters stop (design 6.3).
    tailscale_replay: u64,
    failed_tailscale_replay: Option<StagedSaveOwner>,
    /// Baseline of a Save waiting for a lifecycle operation or queued restart,
    /// and whether any blocked Save asked for an automatic rebuild.
    blocked_save: Option<(Value, bool)>,
}

#[derive(Clone)]
struct RuntimeKernelReceipt {
    generation: u64,
    intent: u64,
    publication: RuntimeReceiptPublication,
    operation: daemon::RuntimeConfigOperation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuntimeReceiptPublication {
    Current,
    RegenerationSuperseded,
    StagedSaveSuperseded,
}

// This observer owns only the original post-K native retirement. It never owns
// durable D, host effects or a later selection intent.
#[derive(Clone)]
struct NativeRetirementObservation {
    pairing: RuntimePairing,
    receipt: RuntimeKernelReceipt,
}

fn listener_retirement_failed(operation: &daemon::RuntimeConfigOperation) -> bool {
    operation.retirement_state == "UNKNOWN"
        && operation.errors.iter().any(|error| {
            error.code == "LISTENER_RETIREMENT_FAILED" && error.effective_path == "inbounds"
        })
}

impl RuntimeKernelReceipt {
    fn native_retirement_debt(&self) -> Option<NativeRetirementDebt> {
        listener_retirement_failed(&self.operation).then(|| NativeRetirementDebt {
            transaction_id: self.operation.transaction_id.clone(),
            runtime_generation: self.generation,
            selection_intent_generation: self.intent,
            retirement_state: "UNKNOWN",
            reason: RuntimeApplyReason {
                code: "LISTENER_RETIREMENT_FAILED",
                path: "inbounds".into(),
            },
        })
    }

    fn result(&self) -> RuntimeApplyResult {
        let durable = self.operation.durable
            && self.operation.state == daemon::RuntimeOperationState::Committed as i32;
        let mut result =
            RuntimeApplyResult::status(if self.publication != RuntimeReceiptPublication::Current {
                "conflict"
            } else if durable {
                "hotApplied"
            } else {
                "hotDurabilityPending"
            });
        result.transaction_id = Some(self.operation.transaction_id.clone());
        result.runtime_generation = Some(self.generation);
        result.selection_intent_generation = Some(self.intent);
        result.core_state = Some("committed");
        result.configuration_durable = Some(durable);
        result.persistence_mode = Some(self.operation.persistence_mode.clone());
        result.retirement_state = Some(self.operation.retirement_state.clone());
        if self.publication == RuntimeReceiptPublication::RegenerationSuperseded {
            result.reasons.push(RuntimeApplyReason {
                code: "OWNER_STATE_SUPERSEDED",
                path: "desired".into(),
            });
        }
        annotate_native_retirement_debts(
            &mut result,
            self.native_retirement_debt().into_iter().collect(),
        );
        result
    }
}

impl RuntimeConfigApplyState {
    fn network_recovery_blocker(&self) -> Option<&'static str> {
        if self.pending.is_some() || self.automatic_edit.is_some() {
            return Some("a runtime configuration edit is in progress");
        }
        self.host
            .blocks_network_recovery()
            .then_some("a host operation or a non-DNS effect is unsettled")
    }

    fn native_retirement_debts(&self) -> Vec<NativeRetirementDebt> {
        self.native_retirements
            .values()
            .filter_map(|original| original.receipt.native_retirement_debt())
            .collect()
    }

    fn native_retirement_capacity_available(&self) -> bool {
        self.native_retirements
            .values()
            .filter(|original| original.receipt.operation.retirement_state != "DRAINED")
            .count()
            < NATIVE_RETIREMENT_OBSERVATION_LIMIT
    }

    /// Called after settlement has authenticated the exact committed operation.
    /// A newer K/D owner cannot replace an older uncertain native retirement.
    fn observe_native_retirement(
        &mut self,
        pending: &PendingOperation,
        operation: &daemon::RuntimeConfigOperation,
    ) -> bool {
        if let Some(original) = self
            .native_retirements
            .get(&operation.transaction_id)
            .cloned()
        {
            // A proven later D success may advance durability while the first
            // native UNKNOWN proof stays charged to this same original owner.
            if listener_retirement_failed(&original.receipt.operation)
                && operation.durable
                && operation.state == daemon::RuntimeOperationState::Committed as i32
                && operation.candidate_digest == original.receipt.operation.candidate_digest
                && operation.impact_digest == original.receipt.operation.impact_digest
                && identity_equal(
                    operation.before.as_ref(),
                    original.receipt.operation.before.as_ref(),
                )
                && identity_equal(
                    operation.active.as_ref(),
                    original.receipt.operation.active.as_ref(),
                )
                && operation.control_revision == original.receipt.operation.control_revision
            {
                let mut retained = operation.clone();
                retained.retirement_state = "UNKNOWN".into();
                if !listener_retirement_failed(&retained) {
                    retained.errors.extend(
                        original
                            .receipt
                            .operation
                            .errors
                            .iter()
                            .filter(|error| {
                                error.code == "LISTENER_RETIREMENT_FAILED"
                                    && error.effective_path == "inbounds"
                            })
                            .cloned(),
                    );
                }
                if let Some(registered) = self.native_retirements.get_mut(&operation.transaction_id)
                {
                    registered.receipt.operation = retained;
                }
                return false;
            }
            // A later settlement of the same verified operation can deliver the
            // first UNKNOWN proof before its background status task wakes up.
            let _ = self.refresh_native_retirement(
                &original,
                &daemon::RuntimeConfigStatus {
                    contract_version: 1,
                    lookup_state: daemon::RuntimeLookupState::Found as i32,
                    active: operation.active.clone(),
                    operation: Some(operation.clone()),
                    ..Default::default()
                },
            );
            return false;
        }
        self.native_retirements
            .retain(|_, original| original.receipt.operation.retirement_state != "DRAINED");
        // DRAINED has nothing to observe. Other unknown resource-retirement
        // states do not manufacture the fixed listener failure proof.
        if !matches!(operation.retirement_state.as_str(), "PENDING" | "DRAINING")
            && !listener_retirement_failed(operation)
        {
            return false;
        }
        self.native_retirements.insert(
            operation.transaction_id.clone(),
            NativeRetirementObservation {
                pairing: pending.pairing.clone(),
                receipt: RuntimeKernelReceipt {
                    generation: pending.generation,
                    intent: pending.intent,
                    publication: RuntimeReceiptPublication::Current,
                    operation: operation.clone(),
                },
            },
        );
        true
    }

    /// Shared by the real status and background observer paths. This consumes
    /// evidence only: it cannot publish R, acknowledge D or replay native Close.
    fn refresh_native_retirement(
        &mut self,
        original: &NativeRetirementObservation,
        status: &daemon::RuntimeConfigStatus,
    ) -> Option<RuntimeApplyResult> {
        let old = &original.receipt;
        let registered = self.native_retirements.get(&old.operation.transaction_id)?;
        if registered.receipt.generation != old.generation
            || registered.receipt.intent != old.intent
            || registered.pairing != original.pairing
        {
            return None;
        }
        // Core retains the first failed Close proof. Even a later contradictory
        // DRAINED response cannot discharge that original native uncertainty.
        if listener_retirement_failed(&registered.receipt.operation)
            || registered.receipt.operation.retirement_state == "DRAINED"
        {
            return Some(registered.receipt.result());
        }
        let operation = status.operation.as_ref()?;
        if status.contract_version != 1
            || status.lookup_state != daemon::RuntimeLookupState::Found as i32
            || !status.active.as_ref().is_some_and(|active| {
                original.pairing.incarnation.as_deref() == Some(active.incarnation.as_str())
            })
            || operation.contract_version != 1
            || operation.transaction_id != old.operation.transaction_id
            || operation.candidate_digest != old.operation.candidate_digest
            || operation.impact_digest != old.operation.impact_digest
            || !identity_equal(operation.before.as_ref(), old.operation.before.as_ref())
            || !identity_equal(operation.active.as_ref(), old.operation.active.as_ref())
            || operation.control_revision != old.operation.control_revision
            || (registered.receipt.operation.durable && !operation.durable)
            || !matches!(operation.state, x if x == daemon::RuntimeOperationState::Committed as i32
                || x == daemon::RuntimeOperationState::CommittedDurabilityPending as i32)
            || (operation.durable
                && operation.state != daemon::RuntimeOperationState::Committed as i32)
            || !matches!(
                operation.retirement_state.as_str(),
                "PENDING" | "DRAINING" | "DRAINED" | "UNKNOWN"
            )
        {
            return None;
        }
        let mut updated = registered.receipt.clone();
        updated.operation = operation.clone();
        if let Some(kernel) = self.kernel.as_mut().filter(|kernel| {
            kernel.generation == old.generation
                && kernel.intent == old.intent
                && kernel.operation.transaction_id == old.operation.transaction_id
        }) {
            // Keep local supersession separate from the original physical fact.
            kernel.operation = operation.clone();
            updated.publication = kernel.publication;
        }
        if let Some(registered) = self
            .native_retirements
            .get_mut(&old.operation.transaction_id)
        {
            registered.receipt = updated.clone();
        }
        Some(updated.result())
    }

    fn core_receipt_for(&self, transaction: &str, generation: u64) -> Option<RuntimeApplyResult> {
        let mut result = self
            .kernel
            .as_ref()
            .filter(|kernel| {
                kernel.generation == generation && kernel.operation.transaction_id == transaction
            })
            .map(RuntimeKernelReceipt::result)
            .or_else(|| {
                self.last.clone().filter(|result| {
                    result.transaction_id.as_deref() == Some(transaction)
                        && result.runtime_generation == Some(generation)
                })
            })?;
        annotate_native_retirement_debts(&mut result, self.native_retirement_debts());
        Some(result)
    }

    fn requires_regeneration_owner_restart(
        &self,
        generation: u64,
        plan: &daemon::RuntimeConfigPlan,
    ) -> bool {
        plan.no_op
            && self.kernel.as_ref().is_some_and(|kernel| {
                kernel.publication == RuntimeReceiptPublication::RegenerationSuperseded
                    && kernel.generation == generation
                    && identity_equal(kernel.operation.active.as_ref(), plan.expected.as_ref())
            })
    }

    fn host_only_preserves_pending_core(&self, next: &PendingOperation) -> bool {
        let Some(previous) = self.pending.as_ref() else {
            return true;
        };
        next.plan.no_op
            && previous.published
            && previous.generation == next.generation
            && previous.intent == next.intent
            && previous.desired == next.desired
            && previous.candidate == next.candidate
            && next.host_plan.as_ref().is_some_and(|plan| {
                plan.strategy == host_effects::HostEffectStrategy::HostOnly
                    && !plan.effects.is_empty()
            })
            && self.kernel.as_ref().is_some_and(|kernel| {
                kernel.publication == RuntimeReceiptPublication::Current
                    && kernel.generation == next.generation
                    && kernel.intent == previous.intent
                    && kernel.operation.transaction_id == previous.plan.transaction_id
                    && identity_equal(
                        kernel.operation.active.as_ref(),
                        next.plan.expected.as_ref(),
                    )
                    && kernel.operation.control_revision == next.plan.expected_control_revision
            })
    }
}

fn identity_equal(
    a: Option<&daemon::RuntimeIdentity>,
    b: Option<&daemon::RuntimeIdentity>,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            !a.incarnation.is_empty()
                && a.incarnation == b.incarnation
                && a.applied_revision == b.applied_revision
                && a.effective_digest == b.effective_digest
        }
        _ => false,
    }
}

// Versioned consumer policy is checked independently of the producer's boolean.
// Unknown/inconsistent effects cannot acquire consent by omitting the flag.
fn runtime_impact_scope_requires_confirmation(impact: &daemon::RuntimeImpact) -> bool {
    impact.affected_session_classes.iter().any(|class| {
        matches!(
            class.as_str(),
            "existing TUN TCP flows"
                | "existing TUN UDP associations"
                | "affected UDP associations"
                | "API streams on the replaced ingress"
                | "api_generation_handoff_v1"
                | "dashboard updater"
                | "connections using the changed OpenConnect endpoint"
                | "connections using the changed VPN endpoint"
                | "connections using the changed Tor outbound"
        )
    })
}

#[cfg(any(target_os = "android", test))]
fn android_writer_advisory_unavailable(plan: &daemon::RuntimeConfigPlan, tag: &str) -> bool {
    // Core v1 has no dedicated advisory code. Match the paired Core's fixed
    // diagnostic only for the exact Android writer under admission.
    const UNAVAILABLE: &str = "Android warm Tailscale writer admission is unavailable";
    matches!(plan.errors.as_slice(), [error] if error.code == "RESTART_REQUIRED"
        && error.effective_path.strip_prefix("endpoints.") == Some(tag)
        && error.message == UNAVAILABLE)
}

// A selector replacement can retire connections to its old leaf. Core reports
// this as LOCAL_REPLACE, separately from endpoint or listener reconnections.
pub(crate) fn selector_retirement_session(class: &str) -> bool {
    matches!(
        class,
        "internal TCP connections on a changed leaf"
            | "internal UDP associations on a changed leaf"
            | "inbound TCP connections on a changed leaf"
            | "inbound UDP associations on a changed leaf"
    )
}

fn runtime_plan_impacts_supported(plan: &daemon::RuntimeConfigPlan) -> bool {
    const KNOWN_SESSIONS: &[&str] = &[
        "new admissions",
        "log emissions",
        "API streams on the replaced ingress",
        "api_generation_handoff_v1",
        "dashboard updater",
        "changed ingress admissions",
        "affected UDP associations",
        "connections using the changed OpenConnect endpoint",
        "connections using the changed VPN endpoint",
        "connections using the changed Tor outbound",
        "existing TUN TCP flows",
        "existing TUN UDP associations",
        "new TLS admissions",
        "captured provider consumers",
        "dependent listener handoff",
        "new clock consumers",
        "none; candidate not applied",
    ];
    if plan.impacts.iter().any(|impact| {
        !(1..=5).contains(&impact.update_class)
            || (plan.applicable && impact.update_class > 3)
            || (impact.update_class == 1 && impact.reconnect_required)
            || (plan.applicable && impact.affected_session_classes.is_empty())
            || (plan.applicable
                && impact
                    .affected_session_classes
                    .iter()
                    .any(|class| class == "none; candidate not applied"))
            || (plan.applicable
                && plan.client_impact_policy_version == CLIENT_IMPACT_POLICY_VERSION
                && runtime_impact_scope_requires_confirmation(impact)
                && !impact.reconnect_required
                && impact.update_class != 3)
            || impact.affected_session_classes.iter().any(|class| {
                if selector_retirement_session(class) {
                    impact.update_class != daemon::RuntimeUpdateClass::LocalReplace as i32
                        || impact.reconnect_required
                } else {
                    !KNOWN_SESSIONS.contains(&class.as_str())
                }
            })
            || (plan.applicable
                && (impact.reconnect_required || impact.update_class == 3)
                && !impact.affected_session_classes.iter().any(|class| {
                    matches!(
                        class.as_str(),
                        "API streams on the replaced ingress"
                            | "api_generation_handoff_v1"
                            | "dashboard updater"
                            | "changed ingress admissions"
                            | "affected UDP associations"
                            | "connections using the changed OpenConnect endpoint"
                            | "connections using the changed VPN endpoint"
                            | "connections using the changed Tor outbound"
                            | "existing TUN TCP flows"
                            | "existing TUN UDP associations"
                            | "dependent listener handoff"
                    )
                }))
    }) {
        return false;
    }
    let disruptive = plan
        .impacts
        .iter()
        .any(|impact| impact.reconnect_required || impact.update_class == 3);
    if plan.no_op
        && (!plan.applicable || !plan.impacts.is_empty() || plan.impact_confirmation_required)
    {
        return false;
    }
    plan.client_impact_policy_version != CLIENT_IMPACT_POLICY_VERSION
        || plan.impact_confirmation_required == (plan.applicable && disruptive)
}

/// `forwarding_form_switch`: the only inbound difference is the saved Linux
/// MAC-filter TUN moving between its local-only and full forms because host
/// forwarding changed (see [`super::lan_gateway::forwarding_form_switch`]).
/// That inbound replacement is an effective-state switch and applies without
/// confirmation; every other impact is judged as usual. Core's plan-level flag
/// is derived from the same impacts (`runtime_plan_impacts_supported` rejects a
/// plan where it disagrees), so the remaining impacts decide on their own.
fn runtime_plan_needs_local_confirmation(
    plan: &daemon::RuntimeConfigPlan,
    forwarding_form_switch: bool,
) -> bool {
    plan.applicable
        && ((plan.impact_confirmation_required && !forwarding_form_switch)
            || plan
                .impacts
                .iter()
                .filter(|impact| !(forwarding_form_switch && impact.effective_path == "inbounds"))
                .any(|impact| {
                    impact.reconnect_required
                        || impact.update_class == 3
                        || runtime_impact_scope_requires_confirmation(impact)
                }))
}

fn stale_receipt_releases_pending(
    operation: &daemon::RuntimeConfigOperation,
    verified_regeneration_superseded: bool,
) -> bool {
    (operation.durable && operation.state == daemon::RuntimeOperationState::Committed as i32)
        || verified_regeneration_superseded
}

fn terminal_persistence_receipt(
    last: Option<&RuntimeApplyResult>,
    transaction_id: &str,
    generation: u64,
    intent: u64,
) -> Option<RuntimeApplyResult> {
    last.filter(|last| {
        last.status == "hotApplied"
            && last.transaction_id.as_deref() == Some(transaction_id)
            && last.runtime_generation == Some(generation)
            && last.selection_intent_generation == Some(intent)
    })
    .cloned()
}

/// Never rebase an old persistence owner onto a newer graph or cheap control.
/// Status is sampled before the explicit retry; the kernel repeats this CAS.
fn persistence_retry_request(
    plan: &daemon::RuntimeConfigPlan,
    status: &daemon::RuntimeConfigStatus,
) -> Option<daemon::RuntimePersistenceRetryRequest> {
    let operation = status.operation.as_ref()?;
    let active = operation.active.as_ref()?;
    let before = operation.before.as_ref()?;
    if status.contract_version != 1
        || status.lookup_state != daemon::RuntimeLookupState::Found as i32
        || operation.contract_version != 1
        || plan.no_op
        || plan.transaction_id.is_empty()
        || operation.transaction_id != plan.transaction_id
        || operation.candidate_digest != plan.candidate_digest
        || operation.impact_digest != plan.impact_digest
        || !identity_equal(operation.before.as_ref(), plan.expected.as_ref())
        || active.incarnation != before.incarnation
        || active.applied_revision < before.applied_revision
        || active.effective_digest != plan.candidate_digest
        || !identity_equal(status.active.as_ref(), Some(active))
        || status.control_revision != operation.control_revision
        || operation.control_revision < plan.expected_control_revision
        || !matches!(operation.state, x if x == daemon::RuntimeOperationState::Committed as i32
            || x == daemon::RuntimeOperationState::CommittedDurabilityPending as i32)
        || !matches!(
            operation.persistence_mode.as_str(),
            "exact_configuration_file" | "app_authoritative_regeneration"
        )
    {
        return None;
    }
    Some(daemon::RuntimePersistenceRetryRequest {
        contract_version: 1,
        transaction_id: plan.transaction_id.clone(),
        active: Some(active.clone()),
        control_revision: operation.control_revision,
        persistence_mode: operation.persistence_mode.clone(),
    })
}

/// Only generated custom rules are made private inline snapshots. User resource
/// paths retain their native source identity and are captured by kernel Plan.
fn inline_custom_rules(value: &mut Value, user: &UserConfig, directory: &str) -> Result<(), ()> {
    let expected = build_custom_rule_files(user);
    let Some(sets) = value
        .pointer_mut("/route/rule_set")
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for set in sets {
        let Some(path) = set.get("path").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = std::path::Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
        else {
            continue;
        };
        if std::path::Path::new(path).parent() != Some(std::path::Path::new(directory)) {
            continue;
        }
        let Some(source) = expected.get(name) else {
            return Err(());
        };
        let parsed: Value = serde_json::from_str(source).map_err(|_| ())?;
        let rules = parsed
            .get("rules")
            .filter(|v| v.is_array())
            .cloned()
            .ok_or(())?;
        let object = set.as_object_mut().ok_or(())?;
        object.insert("type".into(), Value::String("inline".into()));
        object.insert("rules".into(), rules);
        object.remove("path");
        object.remove("format");
    }
    Ok(())
}

/// Hot Apply must preserve an explicit active route target. The legacy startup
/// builder tolerates dangling references by following the global selector; that
/// fallback is not permission to publish a different live routing intent.
/// Reuse the builder's effective traffic/app gates, including authoritative
/// effects and legacy projections. An absent or empty target still inherits.
pub(super) fn runtime_route_targets_valid(config: &UserConfig) -> bool {
    polaris_config_engine::builder::endpoint_routes::engaged_rule_targeted_server_ids(config)
        .iter()
        .all(|id| id.is_empty() || config.servers.iter().any(|server| server.id == *id))
}

/// Explicit desired-control deltas only. Config-only edits preserve each live
/// selector independently. A removed live member requires a validated fallback.
fn selector_intents(
    previous: &Value,
    candidate: &Value,
    groups: &[daemon::Group],
    freeze_auto: bool,
) -> Result<Vec<daemon::RuntimeSelectorIntent>, ()> {
    let old = previous
        .get("outbounds")
        .and_then(Value::as_array)
        .ok_or(())?;
    let next = candidate
        .get("outbounds")
        .and_then(Value::as_array)
        .ok_or(())?;
    let mut intents = Vec::new();
    for outbound in next
        .iter()
        .filter(|v| v.get("type").and_then(Value::as_str) == Some("selector"))
    {
        let tag = outbound.get("tag").and_then(Value::as_str).ok_or(())?;
        let selected = outbound.get("default").and_then(Value::as_str).ok_or(())?;
        let members = outbound
            .get("outbounds")
            .and_then(Value::as_array)
            .ok_or(())?;
        if !members.iter().any(|v| v.as_str() == Some(selected)) {
            return Err(());
        }
        let old_default = old
            .iter()
            .find(|v| v.get("tag").and_then(Value::as_str) == Some(tag))
            .and_then(|v| v.get("default"))
            .and_then(Value::as_str);
        let live = groups.iter().find(|group| group.tag == tag);
        let removed = live.is_some_and(|group| {
            !members
                .iter()
                .any(|v| v.as_str() == Some(group.selected.as_str()))
        });
        if old_default == Some(selected) && !removed && live.is_some() {
            continue;
        }
        let mut path = Vec::new();
        if live.is_some() {
            let mut current = tag.to_owned();
            loop {
                if path.contains(&current) {
                    return Err(());
                }
                path.push(current.clone());
                let Some(group) = groups.iter().find(|group| group.tag == current) else {
                    break;
                };
                if group.selected.is_empty()
                    || !group.items.iter().any(|item| item.tag == group.selected)
                {
                    return Err(());
                }
                current = group.selected.clone();
            }
        }
        let pin_current_tcp = freeze_auto && old_default == Some(format!("{tag}-test").as_str());
        if pin_current_tcp && path.last().map(String::as_str) != Some(selected) {
            return Err(());
        }
        intents.push(daemon::RuntimeSelectorIntent {
            pin_current_tcp,
            group: tag.to_owned(),
            selected: selected.to_owned(),
            expected_selection_path: path,
        });
    }
    Ok(intents)
}

impl ProxyRuntime {
    /// A cached transaction result is historical; it cannot prove that the
    /// current endpoint still belongs to this startup, including native reloads.
    async fn verify_cached_runtime_pairing(
        &self,
        generation: u64,
    ) -> Result<(), Box<RuntimeApplyResult>> {
        let baseline = self
            .runtime_config_baseline
            .read()
            .ok()
            .and_then(|value| value.clone());
        let Some(baseline) = baseline.filter(|value| value.generation == generation) else {
            return Err(Box::new(RuntimeApplyResult::status("unconfirmed")));
        };
        if baseline.management.is_none() {
            return Err(Box::new(RuntimeApplyResult::status("unconfirmed")));
        }
        let client = self
            .runtime_management_client(generation)
            .await
            .map_err(|_| RuntimeApplyResult::status("unconfirmed"))?;
        paired_runtime_capabilities(&client, &baseline.pairing).await?;
        if self.gate.generation() != generation || self.gate.is_busy() || !self.core_running() {
            return Err(Box::new(RuntimeApplyResult::status("conflict")));
        }
        Ok(())
    }

    pub(super) fn runtime_physical_targets_ready(&self, candidate: &Value) -> bool {
        let Ok(new) = serde_json::from_value::<UserConfig>(candidate.clone()) else {
            return false;
        };
        if !new
            .proxy_mode_type
            .effective_on(self.helper.platform())
            .is_tun()
        {
            return true;
        }
        let Some(old) = self
            .current_config_snapshot()
            .and_then(|value| serde_json::from_value::<UserConfig>(value).ok())
        else {
            return false;
        };
        let Some(plan) = self
            .runtime_binding_state
            .lock()
            .ok()
            .map(|state| state.plan.clone())
        else {
            return false;
        };
        self.runtime_route_targets_reusable(&old, &new, &plan)
    }

    /// Selector-only paths must use the same trusted startup target facts as
    /// graph Apply; a prior inactive host edit cannot make coverage authoritative.
    pub(super) fn runtime_route_targets_reusable(
        &self,
        old: &UserConfig,
        new: &UserConfig,
        plan: &polaris_platform_events::RuntimeBindingPlan,
    ) -> bool {
        let baseline = self.runtime_config_baseline.read().ok();
        let trusted = baseline
            .as_ref()
            .and_then(|value| value.as_ref())
            .map_or(old, |value| &value.physical_route_config);
        crate::runtime::route_binding::runtime_binding_targets_reusable(trusted, new, plan)
    }

    /// Called under the current status stream's generation/session guard.
    pub(crate) fn observe_encrypted_dns(&self, generation: u64, state: i32) {
        *self.encrypted_dns_issue.lock().unwrap() = match state {
            2 => Some((generation, EncryptedDnsIssue::Failed)),
            3 => Some((generation, EncryptedDnsIssue::FakeIpFallback)),
            _ => None,
        };
    }

    pub(crate) fn encrypted_dns_issue(&self) -> Option<EncryptedDnsIssue> {
        let generation = self.core_generation();
        self.encrypted_dns_issue
            .lock()
            .unwrap()
            .filter(|(owner, _)| *owner == generation)
            .map(|(_, issue)| issue)
    }

    pub(crate) fn has_paired_runtime_graph(&self) -> bool {
        self.runtime_config_baseline.read().is_ok_and(|baseline| {
            baseline.as_ref().is_some_and(|baseline| {
                baseline.generation == self.core_generation()
                    && baseline.pairing.incarnation.is_some()
            })
        })
    }

    pub(crate) fn has_saved_external_rule_debt(&self, previous: &Value) -> bool {
        let Some(running) = self.current_config_snapshot() else {
            return false;
        };
        let platform = self.helper.platform();
        match (
            user_config_for_runtime_comparison(running, platform),
            user_config_for_runtime_comparison(previous.clone(), platform),
        ) {
            (Ok(running), Ok(previous)) => {
                build_custom_rule_files(&running) != build_custom_rule_files(&previous)
            }
            _ => true,
        }
    }

    /// 正在跑的核所用的生成输入和产物，落盘后供下次打开 App 时接管同一个核。
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    pub(super) fn applied_core(&self) -> Option<super::quick_connect::AppliedCore> {
        let baseline = self.runtime_config_baseline.read().ok()?;
        let baseline = baseline
            .as_ref()
            .filter(|baseline| baseline.generation == self.core_generation())?;
        Some(super::quick_connect::AppliedCore {
            digest: baseline.observed_active.as_ref()?.effective_digest.clone(),
            generated: baseline.generated.clone(),
            deps: baseline.deps.clone(),
            effective: baseline.physical_route_config.clone(),
        })
    }

    pub(super) fn capture_runtime_config_baseline(
        &self,
        generation: u64,
        deps: GenerateConfigDeps,
        generated: SingBoxConfig,
        physical_route_config: UserConfig,
        pairing: RuntimePairing,
    ) {
        let accepted_host_deps = deps.clone();
        let rule_resource_paths = rule_resource_paths(&physical_route_config, &deps);
        let android_mesh_id = if deps.platform == "android"
            && generated
                .experimental
                .as_ref()
                .is_some_and(|value| value.clash_api.is_some())
        {
            polaris_config_engine::builder::mesh_mode::mode_candidates(&physical_route_config)
                .map(|(_, mesh_id)| mesh_id)
        } else {
            None
        };
        if let Ok(mut baseline) = self.runtime_config_baseline.write() {
            self.clear_tailnet_reconnect();
            if let Some(owner) = baseline
                .as_ref()
                .and_then(|b| b.protected_physical_root.as_ref())
            {
                owner.revoke();
            }
            *baseline = Some(RuntimeConfigBaseline {
                management: ApiEndpoint::from_generated(&generated),
                control: None,
                api_epoch: Arc::default(),
                dashboard_enabled: api_handoff::serves_dashboard(&generated),
                api_saved_projection: None,
                api_handed_off: false,
                api_log_handoff: None,
                generation,
                committed_transaction: None,
                observed_active: None,
                pool_observed_revision: 0,
                observed_control_revision: 0,
                pairing,
                diagnostic_secret_keys: RuntimeConfigBaseline::diagnostic_keys(
                    &physical_route_config,
                ),
                physical_route_config,
                protected_physical_root: None,
                deps,
                rule_resource_paths,
                rejected_rule_sources: Arc::default(),
                generated,
                android_mesh_id,
            });
        }
        if let Ok(mut state) = self.runtime_config_apply.lock() {
            if let Some(h) = state.pending.as_ref().and_then(|p| p.api_handoff.as_ref()) {
                h.revoke();
            }
            let mut previous_host = std::mem::take(&mut state.host);
            // A gate bump or baseline recapture is not proof that the old
            // native process ended. Only the real stop-success clear below
            // releases this ledger, including old-generation PENDING observers.
            let native_retirements = std::mem::take(&mut state.native_retirements);
            *state = RuntimeConfigApplyState::default();
            state.native_retirements = native_retirements;
            state.host.carry_dns_cleanup_from(&mut previous_host);
            state.host.seed(generation, accepted_host_deps);
        }
    }

    fn watched_rule_resource_paths(&self, generation: u64) -> Option<Arc<BTreeSet<PathBuf>>> {
        self.runtime_config_baseline
            .read()
            .ok()?
            .as_ref()
            .filter(|baseline| baseline.generation == generation)
            .map(|baseline| baseline.rule_resource_paths.clone())
    }

    fn settle_builtin_rule_repairs(&self, generation: u64, confirmed: &ObservedRuleResources) {
        if !self
            .builtin_rule_repairs
            .read()
            .is_ok_and(|pending| !pending.is_empty())
        {
            return;
        }
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != generation {
            return;
        }
        let Ok(baseline) = self.runtime_config_baseline.read() else {
            return;
        };
        let Some(active) = baseline
            .as_ref()
            .filter(|entry| entry.generation == generation)
        else {
            return;
        };
        self.retain_builtin_rule_repairs(|tag| {
            let Some(builtin) = find_builtin(tag) else {
                return true;
            };
            let path = Path::new(&active.deps.runtime_rules_dir).join(builtin.file_name);
            if !active.rule_resource_paths.contains(&path) {
                return true;
            }
            let Some(stamp) = confirmed.get(&path).copied().flatten() else {
                return true;
            };
            let canonical_source = active
                .generated
                .route
                .as_ref()
                .and_then(|route| route.rule_set.as_ref())
                .is_some_and(|sources| {
                    sources.iter().any(|source| {
                        source.tag == *tag
                            && source.type_field == "local"
                            && source.path.as_deref().map(Path::new) == Some(path.as_path())
                    })
                });
            !canonical_source || RuleResourceStamp::read(&path) != Some(stamp)
        });
    }

    pub(super) fn spawn_rule_resource_observer(self: &Arc<Self>, generation: u64) {
        let Some(paths) = self.watched_rule_resource_paths(generation) else {
            return;
        };
        let mut accepted = observe_rule_resources(&paths);
        // A source can change between Core's first read and App Ready.
        let mut initial_reconcile = !accepted.is_empty();
        let mut unsettled = None::<(String, _)>;
        let mut rejected_builtin = None::<ObservedRuleResources>;
        let mut tailnet_epoch = 0;
        let owner = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(RULE_RESOURCE_OBSERVATION_INTERVAL).await;
                let Some(runtime) = owner.upgrade() else {
                    break;
                };
                let Some(paths) = runtime.watched_rule_resource_paths(generation) else {
                    break;
                };
                if runtime.helper.platform() == Platform::Win
                    && runtime
                        .reconcile_windows_tailnet(generation, &mut tailnet_epoch)
                        .await
                {
                    continue; // publication replaced the baseline and its watched paths
                }
                let observed = observe_rule_resources(&paths);
                if rejected_builtin.as_ref() == Some(&observed) {
                    continue;
                }
                let rules = runtime.config.dir().join("rules");
                let missing_builtin: Vec<_> = builtin_geo_rulesets()
                    .into_iter()
                    .filter(|builtin| {
                        let path = rules.join(&builtin.file_name);
                        paths.contains(&path)
                            && !resource_file_usable(&path, RuleResourceFormat::Binary)
                    })
                    .map(|builtin| builtin.tag)
                    .collect();
                // A missing built-in keeps its repair notice, and the rules that
                // depend on it stop matching through the same file reconcile.
                if !missing_builtin.is_empty() {
                    let _publication = runtime.gate.lock_generation_publication();
                    if runtime.gate.generation() == generation
                        && runtime
                            .watched_rule_resource_paths(generation)
                            .is_some_and(|latest| Arc::ptr_eq(&latest, &paths))
                    {
                        runtime.require_builtin_rule_repair(missing_builtin);
                    }
                }
                if let Some((transaction, submitted)) = unsettled.take() {
                    let receipt = runtime.runtime_apply_status(transaction.clone()).await;
                    if receipt.runtime_generation == Some(generation)
                        && receipt.configuration_durable == Some(true)
                    {
                        if receipt.status == "hotApplied" {
                            runtime.settle_builtin_rule_repairs(generation, &submitted);
                        }
                        accepted = submitted;
                        initial_reconcile = false;
                        rejected_builtin = None;
                    } else if matches!(receipt.status, "unconfirmed" | "hotDurabilityPending") {
                        unsettled = Some((transaction, submitted));
                        continue;
                    }
                }
                // A registration change already has its own transaction. Only
                // look for file changes to resources in the accepted projection.
                let changed: ObservedRuleResources = observed
                    .iter()
                    .filter(|(path, stamp)| {
                        initial_reconcile
                            || accepted
                                .get(*path)
                                .is_some_and(|previous| previous != *stamp)
                            || rejected_builtin
                                .as_ref()
                                .and_then(|rejected| rejected.get(*path))
                                .is_some_and(|previous| previous != *stamp)
                    })
                    .map(|(path, stamp)| (path.clone(), *stamp))
                    .collect();
                if changed.is_empty() {
                    accepted = observed;
                    continue;
                }
                let Ok(_serial) = runtime.switch_serial.try_lock() else {
                    continue;
                };
                if !runtime
                    .watched_rule_resource_paths(generation)
                    .is_some_and(|latest| Arc::ptr_eq(&latest, &paths))
                {
                    continue;
                }
                let Some(receipt) = runtime
                    .reconcile_running_config(generation, RuleSourceRecovery::Observed(&changed))
                    .await
                else {
                    continue;
                };
                if receipt.runtime_generation == Some(generation)
                    && receipt.configuration_durable == Some(true)
                    && observe_rule_resources(&paths) == observed
                {
                    if receipt.status == "hotApplied" {
                        runtime.settle_builtin_rule_repairs(generation, &observed);
                    }
                    accepted = observed;
                    initial_reconcile = false;
                    rejected_builtin = None;
                } else if receipt.reasons.iter().any(|reason| {
                    reason.code == super::code::BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED
                }) {
                    rejected_builtin = Some(observed);
                } else if matches!(receipt.status, "unconfirmed" | "hotDurabilityPending") {
                    unsettled = receipt.transaction_id.map(|id| (id, observed));
                }
            }
        });
    }

    // Core watches the tailnet file, but Windows can still exclude these hosts
    // before they reach Core. Coalesce writes and retry on the next observation
    // if a concurrent publication moved the graph during Plan or Apply.
    async fn reconcile_windows_tailnet(self: &Arc<Self>, generation: u64, seen: &mut u64) -> bool {
        let epoch = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        if epoch == *seen || !epoch.is_multiple_of(2) {
            return false;
        }
        let Ok(_serial) = self.switch_serial.try_lock() else {
            return false;
        };
        let Some(receipt) = self
            .reconcile_running_config(generation, RuleSourceRecovery::WindowsTailnet)
            .await
        else {
            return false;
        };
        if receipt.status != "conflict" && !receipt.plan_precondition_rejected() {
            *seen = epoch;
        }
        receipt.status == "hotApplied"
    }

    /// Rebuild only the accepted running policy. A rule file repair is limited
    /// to rule-source impacts. Forwarding and tailnet changes also affect TUN.
    async fn reconcile_running_config(
        self: &Arc<Self>,
        generation: u64,
        rule_source_recovery: RuleSourceRecovery<'_>,
    ) -> Option<RuntimeApplyResult> {
        if self.gate.try_idle_generation() != Some(generation)
            || !self.core_running()
            || self.selector_reconcile.is_required()
            || self.has_uncommitted_rule_content()
            || !self
                .pending_force_restart
                .read()
                .is_ok_and(|choice| choice.is_none())
            || !self.runtime_config_apply.lock().is_ok_and(|state| {
                state.pending.is_none()
                    && state.restart.is_none()
                    && state.automatic_edit.is_none()
                    && !state.host.has_pending()
                    && state
                        .impact
                        .as_ref()
                        .is_none_or(PreparedImpactChoice::only_changes_proxy_listener_ports)
            })
        {
            return None;
        }
        let (Some(mut running), Ok(desired)) =
            (self.current_config_snapshot(), self.config.current())
        else {
            return None;
        };
        if let RuleSourceRecovery::BuiltinRepair(_, tags) = rule_source_recovery {
            crate::runtime::geo_seed::clear_builtin_geo_metadata(&mut running, tags);
        }
        // A file or host change can rebuild the accepted policy, never
        // the saved listener ports still waiting for confirmation.
        let (client, pending) = match Box::pin(self.prepare_runtime_candidate(
            running,
            Some(&desired),
            None,
            false,
            false,
            true,
            rule_source_recovery,
        ))
        .await
        {
            Ok(prepared) => prepared,
            Err(result) => return Some(*result),
        };
        if pending.generation != generation
            || matches!(
                rule_source_recovery,
                RuleSourceRecovery::Observed(_) | RuleSourceRecovery::BuiltinRepair(..)
            ) && !rule_source_impacts_only(&pending.plan)
            || pending
                .host_plan
                .as_ref()
                .is_some_and(|plan| !plan.effects.is_empty())
        {
            return None;
        }
        // Replan on our next observation so each candidate goes through the
        // same route/DNS and host-impact checks before the existing writer.
        Some(
            Box::pin(self.execute_prepared_runtime_candidate(client, pending, None, false, 0))
                .await,
        )
    }

    /// The caller holds the configuration switch guard from file publication
    /// through this receipt. Only the accepted running policy is rebuilt.
    pub(crate) async fn apply_builtin_rule_file_repair(
        self: &Arc<Self>,
        _serial: &AsyncMutexGuard<'_, ()>,
        generation: u64,
        paths: &BTreeSet<PathBuf>,
        repaired_tags: &[String],
    ) -> Option<RuntimeApplyResult> {
        let files = observe_rule_resources(paths);
        let source = if repaired_tags.is_empty() {
            RuleSourceRecovery::Observed(&files)
        } else {
            RuleSourceRecovery::BuiltinRepair(&files, repaired_tags)
        };
        self.reconcile_running_config(generation, source).await
    }

    /// Host forwarding moved the selected TUN between local-only and full. Core
    /// replaces `tun-in` in place, so this is the same running policy rebuild
    /// as a rule file change; the form switch itself needs no confirmation.
    #[cfg(desktop)]
    pub(super) async fn reconcile_forwarding(
        self: &Arc<Self>,
        generation: u64,
        _serial: &AsyncMutexGuard<'_, ()>,
    ) -> Option<RuntimeApplyResult> {
        self.reconcile_running_config(generation, RuleSourceRecovery::Disabled)
            .await
    }

    #[cfg(target_os = "android")]
    pub(crate) fn live_rule_directories(
        &self,
        generation: u64,
    ) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
        let baseline = self.runtime_config_baseline.read().ok()?;
        let current = baseline
            .as_ref()
            .filter(|entry| entry.generation == generation)?;
        Some((
            std::path::PathBuf::from(&current.deps.custom_rules_dir),
            std::path::PathBuf::from(&current.deps.tailnet_rules_dir),
        ))
    }
    pub(super) fn clear_runtime_config_baseline(&self) {
        self.clear_tailnet_reconnect();
        if let Ok(mut baseline) = self.runtime_config_baseline.write() {
            if let Some(previous) = baseline.take() {
                previous.api_epoch.invalidate();
                if let Some(owner) = previous.protected_physical_root {
                    owner.revoke();
                }
            }
        }
        if let Ok(mut state) = self.runtime_config_apply.lock() {
            if let Some(h) = state.pending.as_ref().and_then(|p| p.api_handoff.as_ref()) {
                h.revoke();
            }
            let mut previous_host = std::mem::take(&mut state.host);
            *state = RuntimeConfigApplyState::default();
            state.host.carry_dns_cleanup_from(&mut previous_host);
        }
    }

    pub(super) fn attach_protected_physical_root(
        &self,
        generation: u64,
        network_epoch: u64,
        owner: Arc<ProtectedPhysicalRoot>,
    ) {
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != generation
            || !self.core_running()
            || self.network_epoch() != Some(network_epoch)
        {
            owner.revoke();
            return;
        }
        if let Ok(mut baseline) = self.runtime_config_baseline.write() {
            if let Some(baseline) = baseline.as_mut().filter(|b| b.generation == generation) {
                if let Some(previous) = baseline.protected_physical_root.replace(Arc::clone(&owner))
                {
                    if !Arc::ptr_eq(&previous, &owner) {
                        previous.revoke();
                    }
                }
                return;
            }
        }
        owner.revoke();
    }

    #[cfg(desktop)]
    pub(super) fn revoke_protected_physical_root(&self) {
        if let Ok(baseline) = self.runtime_config_baseline.read() {
            if let Some(owner) = baseline
                .as_ref()
                .and_then(|b| b.protected_physical_root.as_ref())
            {
                owner.revoke();
            }
        }
    }

    fn protected_runtime_publication_current(&self, pending: &PendingOperation) -> bool {
        pending.protected_binding_plan.as_ref().is_none_or(|proof| {
            self.network_epoch()
                .is_some_and(|epoch| proof.publication_current(pending.generation, epoch))
        })
    }

    async fn verify_prepared_physical_bindings(&self, pending: &PendingOperation) -> bool {
        let Some(proof) = pending.protected_binding_plan.as_ref() else {
            return true;
        };
        let Some(epoch) = self.network_epoch() else {
            return false;
        };
        proof.verify(pending.generation, epoch).await.is_ok()
    }
    pub(super) fn native_retirement_debts(&self) -> Vec<NativeRetirementDebt> {
        self.runtime_config_apply
            .lock()
            .ok()
            .map(|state| state.native_retirement_debts())
            .unwrap_or_default()
    }

    pub(super) fn native_retirement_pending(&self) -> bool {
        self.runtime_config_apply.lock().is_ok_and(|state| {
            state
                .native_retirements
                .values()
                .any(|original| listener_retirement_failed(&original.receipt.operation))
        })
    }

    pub(super) fn runtime_configuration_unsettled_for_recovery(&self) -> bool {
        self.runtime_config_apply.lock().map_or(true, |state| {
            state.pending.is_some() || state.automatic_edit.is_some() || state.host.has_pending()
        })
    }

    /// An automatic restart replays the accepted Core snapshot. DNS cleanup
    /// keeps its own durable authority, while other unsettled edits still hold it.
    pub(super) fn network_recovery_dns_pending(&self) -> Result<bool, &'static str> {
        let state = self
            .runtime_config_apply
            .lock()
            .map_err(|_| "runtime state unavailable")?;
        match state.network_recovery_blocker() {
            Some(reason) => Err(reason),
            None => Ok(state.host.has_pending()),
        }
    }

    pub(super) fn network_recovery_waits_for_runtime(&self) -> bool {
        self.runtime_config_apply
            .lock()
            .is_ok_and(|state| state.network_recovery_blocker().is_some())
    }

    pub(super) fn annotate_runtime_native_result(&self, result: &mut RuntimeApplyResult) {
        annotate_native_retirement_debts(result, self.native_retirement_debts());
    }

    fn runtime_native_result(&self, mut result: RuntimeApplyResult) -> RuntimeApplyResult {
        self.annotate_runtime_native_result(&mut result);
        result
    }

    fn remember_runtime_result(&self, mut result: RuntimeApplyResult) -> RuntimeApplyResult {
        self.annotate_runtime_host_result(&mut result);
        if let Ok(mut state) = self.runtime_config_apply.lock() {
            state.host.remember_result(&result);
            state.last = Some(result.clone());
        }
        if result.pending_apply
            && !(result.status == "nativeCleanupUnknown"
                && result.configuration_durable == Some(true))
        {
            self.restart_deferred.store(true, Ordering::SeqCst);
        }
        self.push_pending_changes();
        result
    }
    pub(super) fn defer_runtime_apply(&self) {
        self.restart_deferred.store(true, Ordering::SeqCst);
        self.push_pending_changes();
    }
    #[cfg(any(test, feature = "native-production-verification"))]
    fn restart_choice(
        &self,
        candidate: &Value,
        code: &'static str,
        paths: Vec<String>,
        generation: u64,
        intent: u64,
    ) -> RuntimeApplyResult {
        self.restart_choice_at_revision(candidate, code, paths, generation, intent, None)
    }

    fn restart_choice_at_revision(
        &self,
        candidate: &Value,
        code: &'static str,
        paths: Vec<String>,
        generation: u64,
        intent: u64,
        expected_revision: Option<u64>,
    ) -> RuntimeApplyResult {
        if self.gate.is_busy() || !self.selector_operation_is_current(generation, intent) {
            return RuntimeApplyResult::status("conflict");
        }
        let Some(running) = self.current_config_snapshot() else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        let saved_revision = if let Some(expected) = expected_revision {
            let current = self
                .config
                .try_with_saved_commit(|desired| {
                    desired == candidate && self.saved_revision_matches(Some(expected))
                })
                .unwrap_or(false);
            if !current {
                return RuntimeApplyResult::status("conflict");
            }
            expected
        } else {
            self.config.saved_revision()
        };
        let token = format!(
            "{}:{}:{}",
            generation,
            intent,
            self.force_restart_seq.fetch_add(1, Ordering::SeqCst)
        );
        let choice = RestartChoice {
            token: token.clone(),
            candidate: candidate.clone(),
            saved_revision,
            generation,
            intent,
            running,
        };
        let mut result = RuntimeApplyResult::restart_required(code, paths);
        result.restart_confirmation = Some(token);
        if let Ok(mut state) = self.runtime_config_apply.lock() {
            state.restart = Some(choice);
            state.impact = None;
        }
        result
    }

    /// Reconcile the live policy for the active TS exit without admitting the saved graph.
    pub(crate) async fn apply_saved_login_fallback_patch(
        &self,
        saved: &Value,
        generation: u64,
        switch_guard: &AsyncMutexGuard<'_, ()>,
    ) -> bool {
        let intent = self.selector_reconcile.intent_generation();
        let selected = self.current_config.read().ok().and_then(|current| {
            current.as_ref().map(|running| {
                running
                    .get("selectedServerId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        });
        let mut projected = None;
        if let (Some(selected), Some(enabled)) = (
            selected,
            saved
                .get("meshLoginFallbackDirect")
                .and_then(Value::as_bool),
        ) {
            projected = self
                .try_owned_runtime_saved_commit(generation, intent, None, None, |latest| {
                    // Other saves can advance D while this global setting retains
                    // its authority. The live exit belongs exclusively to R.
                    if latest
                        .get("meshLoginFallbackDirect")
                        .and_then(Value::as_bool)
                        != Some(enabled)
                    {
                        return Err(RuntimeClaimError::Rejected);
                    }
                    self.with_runtime_candidate_claim(true, generation, intent, || {
                        self.project_saved_login_fallback(selected.as_deref(), enabled)
                    })?
                    .ok_or(RuntimeClaimError::Rejected)
                })
                .await;
            if projected == Some(true) {
                self.reconcile_login_fallback_for_generation(switch_guard, generation, intent)
                    .await;
            }
        }
        if projected.is_some() {
            self.push_pending_changes();
            return self.selector_operation_is_current(generation, intent);
        }
        // The Android bridge can be unavailable while this lifecycle still owns a Core.
        self.status.read().is_ok_and(|status| !status.running)
            && self.gate.try_idle_generation() == Some(generation)
    }

    /// A Save can authorize only the freshly persisted candidate. An old saved
    /// diff, recovery owner, or lifecycle operation remains explicit work.
    /// Without `auto_rebuild`, a restart stays pending for the user to apply.
    pub(crate) async fn apply_staged_save_if_current<F>(
        self: &Arc<Self>,
        previous: Value,
        candidate: Value,
        owner: StagedSaveOwner,
        auto_rebuild: bool,
        on_current: F,
    ) -> Option<RuntimeApplyResult>
    where
        F: FnOnce(&Value) + Send,
    {
        let policy = if auto_rebuild {
            StagedSavePolicy::Rebuild
        } else {
            StagedSavePolicy::HotOnly
        };
        self.apply_staged_save(previous, candidate, owner, policy, on_current)
            .await
    }

    /// A committed edit can publish only its own revision. Occupied runtimes
    /// leave it visible in the existing pending changes.
    pub(crate) async fn apply_saved_edit_if_current<F>(
        self: &Arc<Self>,
        previous: Value,
        candidate: Value,
        owner: StagedSaveOwner,
        scope: SavedEditScope,
        on_current: F,
    ) -> Option<RuntimeApplyResult>
    where
        F: FnOnce(&Value) + Send,
    {
        self.apply_staged_save(
            previous,
            candidate,
            owner,
            StagedSavePolicy::ExactRevision(scope),
            on_current,
        )
        .await
    }

    async fn apply_staged_save<F>(
        self: &Arc<Self>,
        previous: Value,
        candidate: Value,
        owner: StagedSaveOwner,
        policy: StagedSavePolicy,
        on_current: F,
    ) -> Option<RuntimeApplyResult>
    where
        F: FnOnce(&Value) + Send,
    {
        let _serial = self.switch_serial.lock().await;
        let current = || {
            self.selector_intent_is_current(owner.intent)
                && self
                    .config
                    .with_current(|saved| {
                        self.config.saved_revision() == owner.revision && saved == &candidate
                    })
                    .unwrap_or(false)
        };
        if !current() {
            self.push_pending_changes();
            return None;
        }
        on_current(&candidate);
        let lifecycle_blocked = self.save_blocked_by_lifecycle();
        let auto_rebuild = matches!(policy, StagedSavePolicy::Rebuild);
        let exact = matches!(policy, StagedSavePolicy::ExactRevision(_));
        if previous == candidate
            || self.provider_exited()
            || !self.selector_operation_is_current(owner.generation, owner.intent)
            || lifecycle_blocked
            || self.selector_reconcile.is_required()
            || !self
                .switch_snapshot
                .read()
                .is_ok_and(|snapshot| snapshot.is_some())
            || !self
                .startup_snapshot
                .read()
                .is_ok_and(|snapshot| snapshot.is_some())
            || !self
                .current_config
                .read()
                .is_ok_and(|config| config.is_some())
            || !self
                .runtime_config_apply
                .lock()
                .is_ok_and(|state| state.pending.is_none())
        {
            if lifecycle_blocked && !exact {
                self.defer_blocked_save(previous, auto_rebuild);
            }
            self.push_pending_changes();
            return None;
        }
        let runtime_candidate = match &policy {
            StagedSavePolicy::ExactRevision(SavedEditScope::RuleRestore(categories)) => {
                self.rule_restore_runtime_candidate(&previous, &candidate, categories)
            }
            _ if self.pending_changes_against(Some(&previous)).pending_apply => None,
            _ => Some(candidate.clone()),
        };
        let Some(runtime_candidate) = runtime_candidate else {
            self.push_pending_changes();
            return None;
        };
        if exact
            && !self
                .pending_changes_against(Some(&runtime_candidate))
                .pending_apply
        {
            self.push_pending_changes();
            return None;
        }
        let full_save = !exact || runtime_candidate == candidate;
        let mut result = Box::pin(self.apply_runtime_candidate_with_policy(
            runtime_candidate,
            Some(&candidate),
            Some(owner),
            true,
            auto_rebuild,
            RuntimeApplyRejectionFeedback::None,
        ))
        .await;
        if auto_rebuild && result.restart_confirmation.is_some() {
            drop(_serial);
            return Some(Box::pin(self.apply_required_restart(result)).await);
        }
        // A scoped edit may contain only part of the saved graph. The replay
        // reads that graph in full, so it must not consume unrelated edits.
        if full_save {
            self.schedule_tailscale_replay(&mut result, owner, auto_rebuild);
        }
        let current_owner =
            current() && self.selector_operation_is_current(owner.generation, owner.intent);
        if current_owner
            && matches!(
                result.status,
                "hotApplied" | "hotDurabilityPending" | "nativeCleanupUnknown" | "rejected"
            )
        {
            owner.bind_rejection(&mut result);
            return Some(result);
        }
        if !current_owner {
            self.push_pending_changes();
        }
        // Retain an admitted operation's exact recovery owner across a later
        // desired/selector intent. Stale success does not become a success toast.
        self.retain_staged_save_recovery_receipt(owner, &mut result)
            .then_some(result)
    }

    /// A scoped rule restore may leave previously saved listener ports in D.
    /// Apply its changes and dependencies over R. Other runtime debt still blocks Save.
    fn rule_restore_runtime_candidate(
        &self,
        previous: &Value,
        saved: &Value,
        categories: &[BackupCategory],
    ) -> Option<Value> {
        let (mut running, _) = self.running_without_other_config_debt(previous)?;

        // Read values from D itself to retain local resource metadata.
        let before = pick_categories(previous, categories);
        let after = pick_categories(saved, categories);
        let before = before.as_object()?;
        let after = after.as_object()?;
        let candidate = running.as_object_mut()?;
        for key in before
            .keys()
            .chain(after.keys().filter(|key| !before.contains_key(*key)))
        {
            if previous.get(key) != saved.get(key) {
                restore_value(candidate, key, saved.get(key));
            }
        }
        Some(running)
    }

    fn running_without_other_config_debt(&self, previous: &Value) -> Option<(Value, bool)> {
        let running = self.current_config_snapshot()?;
        let prior_without_ports = with_listener_ports(previous, &running)?;
        let listener_ports_pending = prior_without_ports != *previous;
        (!self
            .pending_changes_against(Some(&prior_without_ports))
            .pending_apply)
            .then_some((running, listener_ports_pending))
    }

    fn editor_runtime_candidate(
        &self,
        before: &Value,
        after: &Value,
        source: HotEditSource,
    ) -> Option<(Value, Value)> {
        if !matches!(
            self.helper.platform(),
            Platform::Mac | Platform::Win | Platform::Linux
        ) {
            return None;
        }
        // Project one editor's change onto the live config. Keep related writes
        // together (rule mirrors, or a deleted app and its rule).
        let changed = |key: &str| before.get(key) != after.get(key);
        let dns_config = "dnsConfig";
        // The default DNS action and its legacy FakeIP flags are one edit.
        let default_action = before.pointer("/dnsDefaults/unmatchedAction")
            != after.pointer("/dnsDefaults/unmatchedAction");
        let editors: &[&[&str]] = &[
            &[
                "trafficRules",
                "routeRuleOrder",
                "policyRules",
                "customRules",
            ],
            &["appRules", "customAppPresets"],
            &["appRoutingEnabled"],
            &["regionRouting"],
            &["networkProfiles"],
            &["logLevel"],
            if default_action {
                &["dnsDefaults", dns_config]
            } else {
                &["dnsDefaults"]
            },
            &[
                "dnsServers",
                "dnsServerGroups",
                "dnsRules",
                "dnsRuleOrder",
                "fakeIpFilter",
                "fakeIpFilterList",
                dns_config,
            ],
        ];
        let fields: &[&str] = match source {
            // Only the subscription reconciler owns membership, validators and
            // the fallback selection when a refresh removes the selected node.
            HotEditSource::Subscription => &["servers", "subscriptions", "selectedServerId"],
            // Ordinary node edits and route changes to existing mesh endpoints
            // use the live listener ports and still need Core admission.
            HotEditSource::Editor
                if changed("servers")
                    && crate::commands::server::is_manual_server_edit(before, after) =>
            {
                &[
                    "servers",
                    "selectedServerId",
                    "recentServerIds",
                    "autoSelectPins",
                ]
            }
            HotEditSource::Editor
                if crate::commands::subscription::is_subscription_delete(before, after) =>
            {
                &[
                    "servers",
                    "subscriptions",
                    "selectedServerId",
                    "recentServerIds",
                    polaris_store::SELECTION_INTENT_KEY,
                ]
            }
            _ => editors
                .iter()
                .copied()
                .find(|fields| fields.iter().any(|key| changed(key)))?,
        };
        let before_fields = before.as_object()?;
        let after_fields = after.as_object()?;
        if before_fields
            .keys()
            .chain(after_fields.keys())
            .any(|key| !fields.contains(&key.as_str()) && changed(key))
        {
            return None;
        }
        let hot_dns_options = if default_action {
            ["enableFakeIp", "fakeIpTunAutoEnable"]
        } else {
            ["dnsTimeoutMs", "optimisticCache"]
        };
        let dns_option_edit = if changed(dns_config) {
            let old_dns = before.get(dns_config)?.as_object()?;
            let new_dns = after.get(dns_config)?.as_object()?;
            if old_dns.keys().chain(new_dns.keys()).any(|key| {
                !hot_dns_options.contains(&key.as_str()) && old_dns.get(key) != new_dns.get(key)
            }) {
                return None;
            }
            Some((old_dns, new_dns))
        } else {
            None
        };
        let (running, listener_ports_pending) = self.running_without_other_config_debt(before)?;
        if !listener_ports_pending {
            return None;
        }
        let mut candidate = running.clone();
        for &key in fields {
            if key != dns_config && changed(key) {
                restore_value(candidate.as_object_mut()?, key, after.get(key));
            }
        }
        if let Some((old_dns, new_dns)) = dns_option_edit {
            let live_dns = candidate.get_mut(dns_config)?.as_object_mut()?;
            for key in hot_dns_options {
                if old_dns.get(key) != new_dns.get(key) {
                    restore_value(live_dns, key, new_dns.get(key));
                }
            }
        }
        Some((running, candidate))
    }

    fn save_blocked_by_lifecycle(&self) -> bool {
        self.gate.is_busy()
            || !self
                .pending_force_restart
                .read()
                .is_ok_and(|choice| choice.is_none())
    }

    /// A background publication can report a rejection independently of the
    /// already successful save. Confirmation stays in the existing pending bar.
    pub(crate) fn report_saved_config_rejection(
        &self,
        owner: StagedSaveOwner,
        result: &RuntimeApplyResult,
    ) {
        if result.status == "rejected"
            && !self.gate.is_busy()
            && owner.is_current(self)
            && !self.notify_native_service(super::NativeServiceEvent::SavedApplyRejected(owner))
        {
            self.publish_proxy_error(
                "runtime configuration rejected",
                super::code::RUNTIME_APPLY_REJECTED,
            );
        }
    }

    /// A Save behind a lifecycle operation or a queued restart replays the
    /// newest saved revision once they clear. Later blocked Saves keep the first
    /// baseline. This Save supersedes a queued restart of `previous`, so the
    /// replay starts from the running configuration. The replay rebuilds
    /// automatically if any blocked Save would have.
    fn defer_blocked_save(self: &Arc<Self>, previous: Value, auto_rebuild: bool) {
        let superseded = self.pending_force_restart.read().is_ok_and(|queued| {
            matches!(
                queued.as_ref(),
                Some((_, queued, super::ForceRestartSource::Confirmed { .. })) if *queued == previous
            )
        });
        let Some(previous) = (if superseded {
            self.current_config_snapshot()
        } else {
            Some(previous)
        }) else {
            return;
        };
        let Ok(mut state) = self.runtime_config_apply.lock() else {
            return;
        };
        if let Some((_, blocked_auto_rebuild)) = state.blocked_save.as_mut() {
            *blocked_auto_rebuild |= auto_rebuild;
            return;
        }
        state.blocked_save = Some((previous, auto_rebuild));
        drop(state);
        let me = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = me.gen_changed.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                if me.gate.is_busy() {
                    continue;
                }
                if !me.core_running() {
                    if let Ok(mut state) = me.runtime_config_apply.lock() {
                        state.blocked_save = None;
                    }
                    return;
                }
                if !me.save_blocked_by_lifecycle() {
                    break;
                }
            }
            let Some((previous, auto_rebuild)) = me
                .runtime_config_apply
                .lock()
                .ok()
                .and_then(|mut state| state.blocked_save.take())
            else {
                return;
            };
            let Ok((saved, revision)) = me
                .config
                .with_current(|saved| (saved.clone(), me.config.saved_revision()))
            else {
                return;
            };
            let owner = StagedSaveOwner::capture(&me, revision);
            let result = Box::pin(me.apply_staged_save_if_current(
                previous,
                saved,
                owner,
                auto_rebuild,
                |_| {},
            ))
            .await;
            log::info!(
                "blocked save replayed: status={:?}",
                result.map(|result| result.status)
            );
        });
    }

    /// Plan a single edit while D still belongs to the preceding revision.
    /// Only the exact canonical candidate may claim the admitted transaction.
    pub(crate) async fn apply_hot_config_edit(
        self: &Arc<Self>,
        edit: &PreparedConfigEdit,
    ) -> Result<HotConfigEditOutcome, polaris_store::StoreError> {
        self.apply_hot_config_edit_inner(edit, HotEditSource::Editor, true)
            .await
    }

    pub(crate) async fn apply_hot_config_edit_without_restart(
        self: &Arc<Self>,
        edit: &PreparedConfigEdit,
    ) -> Result<HotConfigEditOutcome, polaris_store::StoreError> {
        self.apply_hot_config_edit_inner(edit, HotEditSource::Editor, false)
            .await
    }

    pub(crate) async fn apply_hot_subscription_edit(
        self: &Arc<Self>,
        edit: &PreparedConfigEdit,
        auto_rebuild: bool,
    ) -> Result<HotConfigEditOutcome, polaris_store::StoreError> {
        self.apply_hot_config_edit_inner(edit, HotEditSource::Subscription, auto_rebuild)
            .await
    }

    pub(crate) async fn apply_hot_rule_resource_edit(
        self: &Arc<Self>,
        edit: &PreparedConfigEdit,
        auto_rebuild: bool,
    ) -> Result<HotConfigEditOutcome, polaris_store::StoreError> {
        self.apply_hot_config_edit_inner(edit, HotEditSource::RuleResource, auto_rebuild)
            .await
    }

    /// Without `auto_rebuild` (background refreshes), a restart returns
    /// `NeedsManual` before writing, and the caller saves it as pending work.
    async fn apply_hot_config_edit_inner(
        self: &Arc<Self>,
        edit: &PreparedConfigEdit,
        source: HotEditSource,
        auto_rebuild: bool,
    ) -> Result<HotConfigEditOutcome, polaris_store::StoreError> {
        let queued_at = Instant::now();
        let _serial = self.switch_serial.lock().await;
        let started_at = Instant::now();
        let owner = StagedSaveOwner::capture(self, edit.revision);
        let not_committed = |outcome| {
            if self.saved_revision_matches(Some(edit.revision)) {
                outcome
            } else {
                HotConfigEditOutcome::Conflict
            }
        };
        let idle = || {
            self.core_generation() == owner.generation
                && self.selector_intent_is_current(owner.intent)
                && !self.gate.is_busy()
        };
        if !idle() || !self.saved_revision_matches(Some(edit.revision)) {
            return Ok(not_committed(HotConfigEditOutcome::Retryable));
        }
        // A credential writer can hold the lifecycle mutex while waiting
        // for ConfigManager. Under the saved writer, observe it without waiting.
        let same_idle_owner = || {
            self.gate.try_idle_generation() == Some(owner.generation)
                && self.selector_intent_is_current(owner.intent)
        };
        // Android's transport may be temporarily unavailable while an owned
        // Core is still running. Only an already stopped lifecycle is offline.
        let stopped = || self.status.read().is_ok_and(|status| !status.running);
        if edit.previous == edit.candidate || stopped() || self.provider_exited() {
            let unchanged = edit.previous == edit.candidate;
            let committed = self.commit_offline_config_edit(edit, owner, unchanged, true)?;
            return Ok(match committed {
                Some(revision) => {
                    // 停核时磁盘即下次运行态，删除副作用沿用旧落盘腿的即时清理。Android 独立 VPN 与 iOS
                    // 仍持有 Ready 的已退出 provider，journal 留给确认的 Stop 或 Apply（同启动腿）。
                    if !unchanged && !cfg!(target_os = "android") && stopped() {
                        self.process_deferred_config_deletions().await;
                    }
                    HotConfigEditOutcome::Saved {
                        runtime_apply: None,
                        revision,
                        saved_offline: !unchanged,
                    }
                }
                None => not_committed(HotConfigEditOutcome::Retryable),
            });
        }

        if !self.core_running() {
            return Ok(not_committed(HotConfigEditOutcome::Retryable));
        }
        let check_projection = || {
            self.hot_config_edit_projection(&edit.previous, Some((&edit.candidate, source)), owner)
        };
        let scoped_edit = match check_projection() {
            Ok(projection) => projection,
            Err(HotConfigEditOutcome::BlockedByPending) => {
                // Bind the proof to the saved writer and hold the accepted
                // runtime publication fence through persistence. Do not wait
                // on the lifecycle while holding the saved writer.
                let mut publication = None;
                let committed = self.config.commit_prepared_config_edit(
                    edit,
                    || {
                        publication = self.gate.try_lock_generation_publication();
                        publication.is_some()
                            && same_idle_owner()
                            && self.status.try_read().is_ok_and(|status| status.running)
                            && !self.selector_reconcile.is_required()
                            && self
                                .pending_force_restart
                                .try_read()
                                .is_ok_and(|choice| choice.is_none())
                            && self.runtime_config_apply.try_lock().is_ok_and(|state| {
                                state.pending.is_none()
                                    && state.automatic_edit.is_none()
                                    && !state.host.has_pending()
                            })
                            && self.current_config.try_read().is_ok_and(|current| {
                                current
                                    .as_ref()
                                    .is_some_and(|running| withdraws_saved_node_edit(edit, running))
                            })
                    },
                    |_| {},
                )?;
                drop(publication);
                if let Some(revision) = committed {
                    self.push_pending_changes();
                    return Ok(HotConfigEditOutcome::Saved {
                        runtime_apply: None,
                        revision,
                        saved_offline: false,
                    });
                }
                return Ok(not_committed(HotConfigEditOutcome::BlockedByPending));
            }
            Err(blocker) => return Ok(not_committed(blocker)),
        };
        let auto_rebuild = auto_rebuild && scoped_edit.is_none();
        let runtime_candidate = scoped_edit
            .as_ref()
            .map_or(&edit.candidate, |(_, candidate)| candidate);
        let observed = matches!(source, HotEditSource::RuleResource)
            .then(|| self.watched_rule_resource_paths(owner.generation))
            .flatten()
            .map(|paths| observe_rule_resources(&paths));
        let recovery = observed
            .as_ref()
            .map_or(RuleSourceRecovery::Disabled, RuleSourceRecovery::Observed);
        // Core's own source refresh can publish between the capability read and
        // Plan. Prospective prepare holds no claim and writes no D, so replanning
        // against the advanced identity leaves Core's CAS contract unchanged.
        let mut replans = 0;
        let (client, mut pending) = loop {
            match Box::pin(self.prepare_runtime_candidate(
                runtime_candidate.clone(),
                Some(&edit.previous),
                Some(owner),
                false,
                true,
                auto_rebuild,
                if replans == 0 {
                    recovery
                } else {
                    RuleSourceRecovery::Disabled
                },
            ))
            .await
            {
                Ok(prepared) => break prepared,
                Err(result) => {
                    let host_changed = result
                        .reasons
                        .iter()
                        .any(|reason| reason.code == super::dns_takeover::HOST_OWNERSHIP_CHANGED);
                    if result.status == "conflict"
                        && !host_changed
                        && replans < RUNTIME_APPLY_REPLANS
                        && idle()
                        && self.saved_revision_matches(Some(edit.revision))
                    {
                        replans += 1;
                        continue;
                    }
                    log::debug!(
                        "automatic config prepare: status={} replans={replans} elapsed_ms={}",
                        result.status,
                        started_at.elapsed().as_millis()
                    );
                    if scoped_edit.is_none()
                        && (result.status == "deferred"
                            || (auto_rebuild && result.restart_required))
                    {
                        match check_projection() {
                            Ok(None) => {}
                            Ok(Some(_)) => {
                                return Ok(not_committed(HotConfigEditOutcome::Retryable))
                            }
                            Err(blocker) => return Ok(not_committed(blocker)),
                        }
                        let Some(revision) = self.config.commit_prepared_config_edit(
                            edit,
                            || {
                                same_idle_owner()
                                    && self.status.try_read().is_ok_and(|status| status.running)
                            },
                            |_| {},
                        )?
                        else {
                            return Ok(not_committed(HotConfigEditOutcome::Retryable));
                        };
                        if result.restart_required {
                            let mut choice = self.restart_choice_at_revision(
                                &edit.candidate,
                                "structuralChange",
                                result
                                    .reasons
                                    .iter()
                                    .map(|reason| reason.path.clone())
                                    .collect(),
                                owner.generation,
                                owner.intent,
                                Some(revision),
                            );
                            if choice.restart_confirmation.is_some() {
                                choice.reasons = result.reasons;
                            }
                            drop(_serial);
                            return Ok(HotConfigEditOutcome::Saved {
                                runtime_apply: Some(Box::new(
                                    Box::pin(self.apply_required_restart(choice)).await,
                                )),
                                revision,
                                saved_offline: false,
                            });
                        }
                        // The deferred worker reads the exact saved revision.
                        let mut result = *result;
                        result.runtime_generation = Some(owner.generation);
                        result.selection_intent_generation = Some(owner.intent);
                        let mut result = self.remember_runtime_result(result);
                        self.schedule_tailscale_replay(
                            &mut result,
                            StagedSaveOwner { revision, ..owner },
                            auto_rebuild,
                        );
                        return Ok(HotConfigEditOutcome::Saved {
                            runtime_apply: Some(Box::new(result)),
                            revision,
                            saved_offline: false,
                        });
                    }
                    let outcome = match result.status {
                        // A refresh cannot stage another confirmation over the
                        // listener. Report the blocker, not supersession.
                        "restartRequired" | "impactConfirmationRequired"
                            if scoped_edit.is_some()
                                && matches!(source, HotEditSource::Subscription) =>
                        {
                            HotConfigEditOutcome::BlockedByPending
                        }
                        "restartRequired" | "impactConfirmationRequired" => {
                            HotConfigEditOutcome::NeedsManual(result.reasons)
                        }
                        "conflict" if host_changed => {
                            HotConfigEditOutcome::HostOwnershipChanged(result.reasons)
                        }
                        "rejected" => HotConfigEditOutcome::Rejected(result.reasons),
                        _ => HotConfigEditOutcome::Retryable,
                    };
                    return Ok(not_committed(outcome));
                }
            }
        };
        let prepared_at = Instant::now();
        if !self.verify_prepared_physical_bindings(&pending).await {
            return Ok(not_committed(HotConfigEditOutcome::Retryable));
        }

        // Recheck the full runtime admission outside the disk writer. The
        // writer itself fences the exact D revision and only reads live facts
        // without waiting for lifecycle, selector, or publication locks.
        match check_projection() {
            Ok(projection) if projection == scoped_edit => {}
            Ok(_) => return Ok(not_committed(HotConfigEditOutcome::Retryable)),
            Err(blocker) => return Ok(not_committed(blocker)),
        }
        if !pending.rejected_rule_sources_are_current() {
            return Ok(not_committed(HotConfigEditOutcome::Retryable));
        }
        let mut publication = AutomaticConfigEdit {
            runtime: self,
            owner: None,
        };
        let edit_scope = if scoped_edit.is_some() {
            AutomaticConfigEditScope::KeepListenerPorts
        } else {
            AutomaticConfigEditScope::Full
        };
        let committing_at = Instant::now();
        let committed = {
            let mut generation_publication = None;
            self.config.commit_prepared_config_edit(
                edit,
                || {
                    if let Some((running, _)) = &scoped_edit {
                        generation_publication = self.gate.try_lock_generation_publication();
                        if generation_publication.is_none()
                            || !self
                                .current_config
                                .try_read()
                                .is_ok_and(|current| current.as_ref() == Some(running))
                        {
                            return false;
                        }
                    }
                    same_idle_owner()
                        && self.status.try_read().is_ok_and(|status| status.running)
                        && !self.selector_reconcile.is_required()
                        && runtime_plan_ticket_is_live(pending.plan.expires_at_unix_milli)
                },
                |revision| publication.publish(StagedSaveOwner { revision, ..owner }, edit_scope),
            )?
        };
        let Some(revision) = committed else {
            return Ok(not_committed(HotConfigEditOutcome::Retryable));
        };
        let applying_at = Instant::now();

        pending.desired = edit.candidate.clone();
        pending.saved_revision = Some(revision);
        let scope = self.config.runtime_deletion_scope(
            &edit.candidate,
            &self.current_config_snapshot().unwrap_or(Value::Null),
            &pending.candidate,
        );
        let mut result = match scope {
            Ok(scope) => {
                pending.deletion_scope = scope;
                Box::pin(self.execute_prepared_runtime_candidate(
                    client,
                    pending,
                    None,
                    false,
                    RUNTIME_APPLY_REPLANS,
                ))
                .await
            }
            Err(_) => {
                let mut result = RuntimeApplyResult::status("conflict");
                result.core_state = Some("unchanged");
                self.remember_runtime_result(result)
            }
        };
        log::debug!(
            "automatic config timing: queue_ms={} prepare_ms={} replans={replans} verify_ms={} store_ms={} apply_ms={} status={}",
            (started_at - queued_at).as_millis(),
            (prepared_at - started_at).as_millis(),
            (committing_at - prepared_at).as_millis(),
            (applying_at - committing_at).as_millis(),
            applying_at.elapsed().as_millis(),
            result.status
        );
        let owner = StagedSaveOwner { revision, ..owner };
        if auto_rebuild && result.restart_confirmation.is_some() {
            drop(_serial);
            return Ok(HotConfigEditOutcome::Saved {
                runtime_apply: Some(Box::new(
                    Box::pin(self.apply_required_restart(result)).await,
                )),
                revision,
                saved_offline: false,
            });
        }
        // Execution can return an unconfirmed result after admitting Apply.
        // Carry its exact same-Core recovery independently of a later intent.
        let owner_current = owner.is_current(self);
        if owner_current {
            owner.bind_rejection(&mut result);
        }
        let runtime_apply =
            if owner_current || self.retain_staged_save_recovery_receipt(owner, &mut result) {
                Some(Box::new(result))
            } else {
                None
            };
        Ok(HotConfigEditOutcome::Saved {
            runtime_apply,
            revision,
            saved_offline: false,
        })
    }

    fn commit_offline_config_edit(
        &self,
        edit: &PreparedConfigEdit,
        owner: StagedSaveOwner,
        unchanged: bool,
        allow_exited_provider: bool,
    ) -> Result<Option<u64>, polaris_store::StoreError> {
        self.config.commit_prepared_config_edit(
            edit,
            || {
                self.gate.try_idle_generation() == Some(owner.generation)
                    && self.selector_intent_is_current(owner.intent)
                    && (unchanged
                        || allow_exited_provider && self.provider_exited()
                        || self.status.try_read().is_ok_and(|status| !status.running))
            },
            |_| {},
        )
    }

    pub(crate) async fn commit_idle_mesh_edit(
        &self,
        edit: &PreparedConfigEdit,
        owner: StagedSaveOwner,
    ) -> Result<Option<u64>, polaris_store::StoreError> {
        let _serial = self.switch_serial.lock().await;
        let saved = self.commit_offline_config_edit(edit, owner, false, false)?;
        if saved.is_some() && !cfg!(target_os = "android") {
            self.process_deferred_config_deletions().await;
        }
        Ok(saved)
    }

    pub(crate) async fn commit_manual_resource_edit(
        &self,
        edit: &PreparedConfigEdit,
        owner: StagedSaveOwner,
    ) -> Result<Option<u64>, polaris_store::StoreError> {
        let _serial = self.switch_serial.lock().await;
        if self
            .hot_config_edit_projection(&edit.previous, None, owner)
            .is_err()
        {
            return Ok(None);
        }
        self.config.commit_prepared_config_edit(
            edit,
            || {
                self.gate.try_idle_generation() == Some(owner.generation)
                    && self.selector_intent_is_current(owner.intent)
                    && self.status.try_read().is_ok_and(|status| status.running)
            },
            |_| {},
        )
    }

    /// A login save may have reached D while its original graph is still
    /// settling. Watch existing Apply/lifecycle publication without issuing a
    /// second Apply or granting login authority from D alone.
    pub(crate) async fn await_tailscale_profile_apply(
        &self,
        server: &Value,
        owner: StagedSaveOwner,
        initial: &RuntimeApplyResult,
        attempt: Option<&crate::runtime::tailscale_login_core::Attempt>,
    ) -> Option<u64> {
        let server_id = server["id"].as_str().expect("validated Tailscale node");
        let mut events = self.runtime_apply_events.subscribe();
        let wait = async {
            loop {
                let (apply_id, lifecycle) = {
                    let observed = events.borrow_and_update();
                    (
                        observed.tailscale_apply_id(owner, initial),
                        observed.lifecycle.clone(),
                    )
                };
                let generation = self.gate.generation();
                if events.has_changed().is_ok_and(|changed| changed) {
                    continue;
                }
                let superseded = lifecycle.as_ref().is_some_and(|event| {
                    let failed = matches!(event.phase, "stopped" | "failed")
                        && (apply_id.is_some() && event.apply_id == apply_id
                            || event.main_generation > owner.generation);
                    let other_ready = event.main_generation == generation
                        && generation != owner.generation
                        && event.apply_id != apply_id;
                    event.terminal && (failed || other_ready)
                });
                // Only the original graph or the exact attributable rebuild
                // can make this saved profile ready for authorization.
                let ready_generation = match apply_id {
                    None => Some(owner.generation),
                    Some(id) => lifecycle
                        .filter(|event| event.apply_id == Some(id) && event.phase == "ready")
                        .map(|event| event.main_generation),
                };
                if !self.saved_revision_matches(Some(owner.revision))
                    || !self.selector_intent_is_current(owner.intent)
                    || attempt.is_some_and(|attempt| attempt.cancelled())
                    || superseded
                    || apply_id.is_none() && generation != owner.generation
                {
                    return None;
                }
                let (settled, failed) = self.runtime_config_apply.lock().ok().map(|state| {
                    let settled = state.pending.is_none();
                    let failed = state.failed_tailscale_replay == Some(owner)
                        || initial.transaction_id.as_ref().is_some_and(|transaction| {
                            state.last.as_ref().is_some_and(|last| {
                                last.transaction_id.as_ref() == Some(transaction)
                                    && matches!(last.status, "rejected" | "conflict")
                            })
                        });
                    (settled, failed)
                })?;
                if failed {
                    return None;
                }
                if settled
                    && ready_generation == Some(generation)
                    && self.core_running()
                    && self.mesh.tailscale_main_entry_state(server_id)
                        == Some(ClaimStateKind::Committed)
                    && self.current_config.read().is_ok_and(|running| {
                        running
                            .as_ref()
                            .and_then(|config| config["servers"].as_array())
                            .is_some_and(|nodes| nodes.contains(server))
                    })
                    && self.gate.try_idle_generation() == Some(generation)
                {
                    return self
                        .saved_revision_matches(Some(owner.revision))
                        .then_some(generation);
                }
                if events.changed().await.is_err() {
                    return None;
                }
            }
        };
        let limit = crate::runtime::tailscale_login_core::DEFAULT_LOGIN_TIMEOUT;
        let cancelled = async {
            match attempt {
                Some(attempt) => attempt.cancellation().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            result = tokio::time::timeout(limit, wait) => result.ok().flatten(),
            () = cancelled => None,
        }
    }

    /// A single editor can publish over pending listener changes. Retain R for the saved CAS.
    fn hot_config_edit_projection(
        &self,
        before: &Value,
        after: Option<(&Value, HotEditSource)>,
        owner: StagedSaveOwner,
    ) -> Result<Option<(Value, Value)>, HotConfigEditOutcome> {
        if !self
            .pending_force_restart
            .read()
            .is_ok_and(|choice| choice.is_none())
            || self.selector_reconcile.is_required()
            || !self.switch_snapshot.read().is_ok_and(|s| s.is_some())
            || !self.startup_snapshot.read().is_ok_and(|s| s.is_some())
            || !self.current_config.read().is_ok_and(|s| s.is_some())
        {
            return Err(HotConfigEditOutcome::Retryable);
        }
        let Ok(state) = self.runtime_config_apply.lock() else {
            return Err(HotConfigEditOutcome::Retryable);
        };
        let same_owner = |generation, intent, revision| {
            (generation, intent, revision) == (owner.generation, owner.intent, owner.revision)
        };
        if state.pending.is_some() {
            return Err(HotConfigEditOutcome::BlockedByPending);
        }
        let confirmation_candidate = state
            .restart
            .as_ref()
            .filter(|choice| same_owner(choice.generation, choice.intent, choice.saved_revision))
            .map(|choice| &choice.candidate)
            .or_else(|| {
                state
                    .impact
                    .as_ref()
                    .filter(|choice| {
                        same_owner(
                            choice.pending.generation,
                            choice.pending.intent,
                            choice.saved_revision,
                        )
                    })
                    .map(|choice| &choice.pending.candidate)
            });
        let awaiting_user = confirmation_candidate.is_some();
        let same_confirmation = confirmation_candidate.is_none_or(|candidate| {
            if candidate == before {
                return true;
            }
            // A saved-config broadcast omits privacy keys. Match exactly that
            // projection too, without accepting any other candidate changes.
            let mut broadcast = before.clone();
            crate::commands::config::strip_privacy_secrets(&mut broadcast);
            candidate == &broadcast
        });
        let active = state.automatic_edit.is_some();
        drop(state);
        if awaiting_user || self.pending_changes_against(Some(before)).pending_apply {
            if !active && same_confirmation {
                if let Some(projected) = after.and_then(|(after, source)| {
                    self.editor_runtime_candidate(before, after, source)
                }) {
                    return Ok(Some(projected));
                }
            }
            return Err(HotConfigEditOutcome::BlockedByPending);
        }
        if active {
            return Err(HotConfigEditOutcome::Retryable);
        }
        Ok(None)
    }

    /// The caller holds switch_serial and the TS state gate through the saved edit.
    pub(crate) fn tailscale_candidate_absent_from_runtime(&self, id: &str) -> bool {
        let excludes = |config: &Value| {
            config["servers"]
                .as_array()
                .is_some_and(|servers| servers.iter().all(|row| row["id"].as_str() != Some(id)))
        };
        !self.core_lifecycle_busy()
            && (!self.tailscale_writer_alive()
                || self
                    .current_config_snapshot()
                    .as_ref()
                    .is_some_and(excludes))
            && self.runtime_config_apply.lock().is_ok_and(|state| {
                state
                    .pending
                    .as_ref()
                    .is_none_or(|pending| excludes(&pending.candidate))
            })
    }

    pub(super) fn config_edit_pending_observation(
        &self,
        published: Option<&(Value, u64)>,
    ) -> (Option<AutomaticConfigEditScope>, bool, bool) {
        let generation = self.gate.generation();
        let intent = self.selector_reconcile.intent_generation();
        let running_idle = self.core_running() && !self.gate.is_busy();
        let selection = published.and_then(|(config, revision)| {
            config
                .get("selectedServerId")
                .and_then(Value::as_str)
                .filter(|id| self.executing_automatic_selection(id, *revision).is_some())
        });
        let owns_current = |owner: &StagedSaveOwner| {
            published.is_some_and(|(_, revision)| owner.revision == *revision)
                && owner.generation == generation
                && owner.intent == intent
                && running_idle
        };
        self.runtime_config_apply
            .lock()
            .map_or((None, selection.is_some(), true), |state| {
                let executing = state
                    .automatic_edit
                    .filter(|(owner, _)| owns_current(owner));
                let recovery = state.pending.as_ref().is_some_and(|pending| {
                    pending.staged_save_owner().is_some_and(|owner| {
                        executing.is_none_or(|(current, _)| current != owner)
                            && !(owns_current(&owner)
                                && selection.is_some_and(|id| {
                                    pending
                                        .candidate
                                        .get("selectedServerId")
                                        .and_then(Value::as_str)
                                        == Some(id)
                                }))
                    })
                });
                (
                    executing.map(|(_, scope)| scope),
                    selection.is_some(),
                    recovery,
                )
            })
    }

    fn retain_staged_save_recovery_receipt(
        &self,
        owner: StagedSaveOwner,
        result: &mut RuntimeApplyResult,
    ) -> bool {
        let Some(transaction_id) = result.transaction_id.as_deref() else {
            return false;
        };
        if self.gate.generation() != owner.generation
            || !self.core_running()
            || !self.runtime_config_apply.lock().is_ok_and(|state| {
                state.pending.as_ref().is_some_and(|pending| {
                    pending.plan.transaction_id == transaction_id
                        && pending.generation == owner.generation
                        && pending.intent == owner.intent
                        && pending.saved_revision == Some(owner.revision)
                })
            })
        {
            return false;
        }
        result.status = "unconfirmed";
        result.ok = false;
        result.pending_apply = true;
        if !self.selector_operation_is_current(owner.generation, owner.intent)
            || !self.saved_revision_matches(Some(owner.revision))
        {
            result.persistence_retryable = Some(false);
        }
        true
    }

    #[cfg(test)]
    fn staged_save_recovery_pending(&self) -> bool {
        self.config_edit_pending_observation(self.config.published_config().as_ref())
            .2
    }

    fn saved_revision_matches(&self, revision: Option<u64>) -> bool {
        revision.is_none_or(|revision| self.config.saved_revision() == revision)
    }

    /// Called with switch_serial held. Does not save D or touch live source files.
    pub(super) async fn apply_runtime_candidate(
        self: &Arc<Self>,
        candidate: Value,
        owner: StagedSaveOwner,
    ) -> RuntimeApplyResult {
        // A broadcast can ask for confirmation but cannot authorize a restart.
        Box::pin(self.apply_runtime_candidate_with_policy(
            candidate,
            None,
            Some(owner),
            false,
            false,
            RuntimeApplyRejectionFeedback::ConfigBroadcast,
        ))
        .await
    }

    pub(super) async fn apply_selected_runtime_candidate(
        self: &Arc<Self>,
        candidate: Value,
        desired: &Value,
        owner: StagedSaveOwner,
    ) -> RuntimeApplyResult {
        // Selecting an Auto scope can replace routes, but does not grant
        // permission to restart if a delayed transaction fails.
        let auto_rebuild = polaris_store::auto_select::target(&candidate).is_none();
        let feedback = desired["selectedServerId"]
            .as_str()
            .and_then(|id| self.executing_automatic_selection(id, owner.revision))
            .map_or(
                RuntimeApplyRejectionFeedback::None,
                RuntimeApplyRejectionFeedback::SelectedExit,
            );
        Box::pin(self.apply_runtime_candidate_with_policy(
            candidate,
            Some(desired),
            Some(owner),
            false,
            auto_rebuild,
            feedback,
        ))
        .await
    }

    async fn apply_runtime_candidate_with_policy(
        self: &Arc<Self>,
        candidate: Value,
        expected_desired: Option<&Value>,
        saved_owner: Option<StagedSaveOwner>,
        staged_save: bool,
        auto_rebuild: bool,
        rejection_feedback: RuntimeApplyRejectionFeedback,
    ) -> RuntimeApplyResult {
        let offer_confirmation = !staged_save;
        let prepared = Box::pin(self.prepare_runtime_candidate(
            candidate,
            expected_desired,
            saved_owner,
            offer_confirmation,
            false,
            auto_rebuild,
            RuleSourceRecovery::Disabled,
        ))
        .await;
        match prepared {
            Ok((client, mut pending)) => {
                pending.rejection_feedback = rejection_feedback;
                Box::pin(self.execute_prepared_runtime_candidate(
                    client,
                    pending,
                    None,
                    offer_confirmation,
                    RUNTIME_APPLY_REPLANS,
                ))
                .await
            }
            Err(result) if result.status == "skipped" => *result,
            Err(result) => self.remember_runtime_result(*result),
        }
    }

    #[cfg(target_os = "android")]
    async fn prepare_android_runtime_writer(
        &self,
        endpoints: &[&polaris_config_engine::singbox::Endpoint],
        removed: &[&polaris_config_engine::singbox::Endpoint],
        capabilities: &daemon::RuntimeCapabilities,
    ) -> Result<Option<AndroidRuntimeWriterAdmission>, &'static str> {
        use super::android_bridge::tailscale_store::{self, RuntimeMainAdmission};
        let supports = |name| {
            capabilities
                .tailscale_hot_features
                .iter()
                .any(|feature| feature == name)
        };
        let warm_removal = supports("ts-android-delete-runtime-v1");
        let startup_removal = supports("ts-android-delete-startup-v1");
        if !removed.is_empty() && !warm_removal && !startup_removal {
            return Ok(None);
        }
        let Some(active) = capabilities.active.as_ref() else {
            return Ok(None);
        };
        let owner = self.android_main_token.lock().ok().and_then(|custody| {
            let owner = custody.as_ref().filter(|owner| {
                owner.start_confirmed
                    && !owner.stop_only
                    && !owner.historic_unknown
                    && owner.stop_inflight.is_none()
            })?;
            let history = owner.runtime_tailscale.as_ref();
            let mut retiring = Vec::with_capacity(removed.len());
            let mut startup = Vec::new();
            for &old in removed {
                if let Some(writer) = history.and_then(|history| {
                    history
                        .writers
                        .iter()
                        .rev()
                        .find(|writer| writer.matches(&active.incarnation, old))
                }) {
                    if !warm_removal {
                        return None;
                    }
                    retiring.push(Arc::clone(writer));
                } else if startup_removal {
                    startup.push(old);
                } else {
                    return None;
                }
            }
            Some((
                owner.birth.clone(),
                owner.exact_target.clone()?,
                history.map(|history| history.original.clone()),
                retiring,
                startup,
            ))
        });
        let Some((birth, target, original, retiring, startup)) = owner else {
            return Ok(None);
        };
        // A strict Reload can replace the startup cohort under the same Android
        // birth. Its live census is separate from the original stop history.
        let current = if original.is_none() || !startup.is_empty() {
            match tailscale_store::observe_main(Some(&target)).await {
                Ok(current) => Some(current),
                Err(_) => return Ok(None),
            }
        } else {
            None
        };
        let startup_parent_nonce = if startup.is_empty() {
            None
        } else {
            let Some((parent, children)) = current
                .as_ref()
                .and_then(|current| current.original().current_start_runs())
                .and_then(<[_]>::split_last)
            else {
                return Ok(None);
            };
            if !startup.iter().all(|endpoint| {
                let Some(state) = endpoint.state_directory.as_deref() else {
                    return false;
                };
                let canonical = std::fs::canonicalize(state).ok();
                children.iter().flat_map(|run| &run.scopes).any(|scope| {
                    scope.tag == endpoint.tag
                        && (scope.state_directory == state
                            || canonical.as_deref() == Some(Path::new(&scope.state_directory)))
                })
            }) {
                return Ok(None);
            }
            Some(parent.run_nonce.as_str())
        };
        let Some(original) = original.as_ref().or(current.as_ref()) else {
            return Ok(None);
        };
        match tailscale_store::check_runtime_main_admission(
            &target,
            original,
            &active.incarnation,
            startup_parent_nonce,
        )
        .await
        {
            Ok(RuntimeMainAdmission::Quarantined) => return Err(ANDROID_TAILSCALE_QUARANTINED),
            Ok(RuntimeMainAdmission::Available { writer_slots })
                if writer_slots < endpoints.len() =>
            {
                return Err(ANDROID_TAILSCALE_WRITER_LIMIT);
            }
            Ok(_) => {}
            Err(_) => return Ok(None),
        }
        let token = birth
            .main_token
            .clone()
            .unwrap_or_else(|| self.mesh.mint_tailscale_main_birth());
        Ok(Some(AndroidRuntimeWriterAdmission {
            birth,
            token,
            target,
            original: original.clone(),
            endpoints: endpoints
                .iter()
                .map(|endpoint| (*endpoint).clone())
                .collect(),
            retiring,
            staged_sources: Vec::new(),
        }))
    }

    #[cfg(target_os = "android")]
    async fn bind_committed_android_runtime_writer(
        &self,
        pending: &PendingOperation,
        operation: &daemon::RuntimeConfigOperation,
    ) -> Result<(), &'static str> {
        use super::android_bridge::tailscale_store;
        let Some(admission) = pending.android_runtime_writer.as_ref() else {
            return Ok(());
        };
        if admission.endpoints.is_empty() {
            self.settle_tailscale_claim(pending, Settle::Committed);
            return Ok(());
        }
        let unknown = "ANDROID_TAILSCALE_WRITER_UNCONFIRMED";
        let active = pending.committed_identity(operation).ok_or(unknown)?;
        let writers = tailscale_store::observe_runtime_main(
            &admission.target,
            &pending.plan.candidate_digest,
            &admission.original,
        )
        .await
        .map_err(|_| unknown)?;
        let (added, retained): (Vec<_>, Vec<_>) = writers.into_iter().partition(|writer| {
            admission
                .endpoints
                .iter()
                .any(|endpoint| writer.matches(&active.incarnation, endpoint))
        });
        if pending.plan.no_op
            || added.len() != admission.endpoints.len()
            || admission.endpoints.iter().any(|endpoint| {
                !added
                    .iter()
                    .any(|writer| writer.matches(&active.incarnation, endpoint))
            })
        {
            return Err(unknown);
        }
        // Settlement holds switch_serial and cannot wait on another Tailscale
        // operation that might need lifecycle or selection serialization.
        let _gate = self.mesh.try_tailscale_state_gate().ok_or(unknown)?;
        let mut slot = self.android_main_token.lock().map_err(|_| unknown)?;
        let owner = slot
            .as_mut()
            .filter(|owner| {
                admission.owns(owner)
                    && owner.birth.main_token.is_some()
                    && self.gate.try_idle_generation() == Some(pending.generation)
            })
            .ok_or(unknown)?;
        let history =
            owner
                .runtime_tailscale
                .get_or_insert_with(|| super::AndroidRuntimeTailscaleCustody {
                    original: admission.original.clone(),
                    writers: Vec::new(),
                });
        // Two successive Plans can share a digest if a node was deleted and
        // re-added. Ignore other bindings only when already proven in this birth.
        if retained.iter().any(|writer| {
            !history
                .writers
                .iter()
                .any(|existing| existing.as_ref() == writer)
        }) {
            return Err(unknown);
        }
        for writer in added {
            if !history
                .writers
                .iter()
                .any(|existing| existing.as_ref() == &writer)
            {
                history.writers.push(Arc::new(writer));
            }
        }
        self.settle_tailscale_claim(pending, Settle::Committed);
        if !operation.durable {
            return Err("ANDROID_TAILSCALE_WRITER_DURABILITY_PENDING");
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_runtime_candidate(
        self: &Arc<Self>,
        candidate: Value,
        expected_desired: Option<&Value>,
        saved_owner: Option<StagedSaveOwner>,
        offer_confirmation: bool,
        prospective: bool,
        auto_rebuild: bool,
        rule_source_recovery: RuleSourceRecovery<'_>,
    ) -> Result<(Arc<SingBoxApiClient>, PendingOperation), Box<RuntimeApplyResult>> {
        let generation = self.gate.generation();
        let intent = self.selector_reconcile.intent_generation();
        let mut left = None;
        let prepared = self
            .prepare_runtime_candidate_inner(
                candidate,
                expected_desired,
                saved_owner,
                offer_confirmation,
                prospective,
                auto_rebuild,
                rule_source_recovery,
                false,
                &mut left,
            )
            .await;
        self.restore_unpublished_mesh_direct(
            prepared,
            left,
            generation,
            intent,
            saved_owner.map(|owner| owner.revision),
        )
        .await
    }

    /// Every decline after the selector-first exit leaves an unpublished candidate:
    /// roll mesh-direct back here once, or hand the command layer a rebuild when the
    /// rollback cannot be proven. A stored impact choice cannot survive the rollback,
    /// because its Plan fences the post-exit control revision, so it is withdrawn and
    /// the change is offered as a rebuild instead of leaving the exit awaiting a user.
    async fn restore_unpublished_mesh_direct(
        &self,
        prepared: Result<(Arc<SingBoxApiClient>, PendingOperation), Box<RuntimeApplyResult>>,
        left: Option<(
            polaris_config_engine::builder::hotswitch::HotSwitchPlan,
            Value,
        )>,
        generation: u64,
        intent: u64,
        saved_revision: Option<u64>,
    ) -> Result<(Arc<SingBoxApiClient>, PendingOperation), Box<RuntimeApplyResult>> {
        let (Err(result), Some((plan, candidate))) = (&prepared, left) else {
            return prepared;
        };
        if let Some(token) = &result.impact_confirmation {
            self.cancel_runtime_impact_choice(token);
        }
        let _write = SELECTOR_WRITE_FENCE.begin().await;
        if self.restore_mesh_direct(&plan, generation).await && result.impact_confirmation.is_none()
        {
            return prepared;
        }
        Err(Box::new(self.restart_choice_at_revision(
            &candidate,
            "structuralChange",
            vec!["runtime.clash_mode".into()],
            generation,
            intent,
            saved_revision,
        )))
    }

    /// `left` holds the selector-first exit from mesh-direct and the candidate it was
    /// taken for, shared with the resource retry so its pending carries the same exit.
    #[allow(clippy::too_many_arguments)]
    async fn prepare_runtime_candidate_inner(
        self: &Arc<Self>,
        candidate: Value,
        expected_desired: Option<&Value>,
        saved_owner: Option<StagedSaveOwner>,
        offer_confirmation: bool,
        prospective: bool,
        auto_rebuild: bool,
        rule_source_recovery: RuleSourceRecovery<'_>,
        host_review_only: bool,
        left: &mut Option<(
            polaris_config_engine::builder::hotswitch::HotSwitchPlan,
            Value,
        )>,
    ) -> Result<(Arc<SingBoxApiClient>, PendingOperation), Box<RuntimeApplyResult>> {
        let decline = |result| Err(Box::new(result));
        let generation = self.gate.generation();
        let intent = self.selector_reconcile.intent_generation();
        let saved_revision = saved_owner.map(|owner| owner.revision);
        let restart_choice = |candidate: &Value, code, paths, generation, intent| {
            if host_review_only {
                RuntimeApplyResult::status("conflict")
            } else if offer_confirmation
                || (!prospective && auto_rebuild && saved_revision.is_some())
            {
                self.restart_choice_at_revision(
                    candidate,
                    code,
                    paths,
                    generation,
                    intent,
                    saved_revision,
                )
            } else {
                RuntimeApplyResult::restart_required(code, paths)
            }
        };
        if saved_owner.is_some_and(|owner| {
            (owner.generation, owner.intent) != (generation, intent)
                || !self.saved_revision_matches(Some(owner.revision))
        }) || self.gate.is_busy()
        {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        let provider_exited = self.provider_exited();
        if !self.core_running() || provider_exited {
            if saved_owner.is_some() {
                return decline(RuntimeApplyResult::status("conflict"));
            }
            if offer_confirmation && !cfg!(target_os = "android") && !provider_exited {
                self.process_deferred_config_deletions().await;
            }
            return decline(RuntimeApplyResult::status("skipped"));
        }
        let desired = match self.config.current() {
            Ok(value) => value,
            Err(_) => return decline(RuntimeApplyResult::status("unconfirmed")),
        };
        if expected_desired.is_some_and(|expected| expected != &desired) {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        let baseline = self
            .runtime_config_baseline
            .read()
            .ok()
            .and_then(|s| s.clone());
        let Some(mut baseline) = baseline.filter(|s| s.generation == generation) else {
            return decline(RuntimeApplyResult::status("unconfirmed"));
        };
        // The pinned management endpoint can advance independently from R after
        // a committed but locally superseded candidate; only HMAC proof updates it.
        let Some(endpoint) = baseline.management.as_ref() else {
            return decline(RuntimeApplyResult::status("unconfirmed"));
        };
        let pending_before_client = self
            .runtime_config_apply
            .lock()
            .ok()
            .and_then(|s| s.pending.clone());
        let mut client = if let Some(h) = pending_before_client
            .as_ref()
            .and_then(|p| p.api_handoff.as_ref())
            .filter(|h| !h.confirmed())
        {
            h.origin.clone()
        } else if let Some(control) = baseline.control.clone() {
            if !control.captured_transport_live() {
                return decline(RuntimeApplyResult::status("unconfirmed"));
            }
            control
        } else {
            match endpoint.connect().await {
                Ok(client) => Arc::new(client),
                Err(_) => return decline(RuntimeApplyResult::status("unconfirmed")),
            }
        };
        // An ambiguous previous Apply is reconciled by its original transaction ID.
        // Never send it again or replace it with a newer candidate blindly.
        let pending = self
            .runtime_config_apply
            .lock()
            .ok()
            .and_then(|s| s.pending.clone());
        let mut host_retry_only = host_review_only;
        if let Some(pending) = pending.filter(|_| !host_review_only) {
            if prospective {
                return decline(RuntimeApplyResult::status("conflict"));
            }
            let result = Box::pin(self.reconcile_runtime_operation(&client, &pending)).await;
            let superseded = result
                .reasons
                .iter()
                .any(|reason| reason.code == "OWNER_STATE_SUPERSEDED");
            host_retry_only = self.runtime_config_apply.lock().is_ok_and(|state| {
                state.host.has_pending()
                    && !state.host.has_in_flight()
                    && state.pending.as_ref().is_some_and(|pending| {
                        pending.published
                            && pending.generation == generation
                            && pending.intent == intent
                            && pending.desired == desired
                            && pending.candidate == candidate
                    })
            });
            if result.status != "rejected"
                && ((!superseded && !host_retry_only)
                    || self.config.current().ok().as_ref() != Some(&candidate))
            {
                return decline(result);
            }
            // A definitive rejection released the old slot. Generic Core
            // persistence remains owned by its original transaction.
            // A same-candidate host retry may proceed only through a fresh NoOp
            // Plan; it does not replace or replay that pending Core transaction.
            baseline = match self
                .runtime_config_baseline
                .read()
                .ok()
                .and_then(|value| value.clone())
            {
                Some(value) if value.generation == generation => value,
                _ => return decline(RuntimeApplyResult::status("unconfirmed")),
            };
        }
        if baseline.management.is_some() {
            match self.runtime_management_client(generation).await {
                Ok(fresh) => client = fresh,
                Err(_) => return decline(RuntimeApplyResult::status("unconfirmed")),
            }
        }

        let mut capabilities = match paired_runtime_capabilities(&client, &baseline.pairing).await {
            Ok(value) => value,
            // Missing RPC/authentication/protocol/manifest/incarnation never grants
            // a same-core restart token. The old baseline must not adopt this peer.
            Err(result) => {
                if !prospective && !host_review_only {
                    if let Ok(mut state) = self.runtime_config_apply.lock() {
                        state.restart = None;
                    }
                }
                return decline(*result);
            }
        };
        if let RuleSourceRecovery::Retry(_, sources, _) = rule_source_recovery {
            if sources.iter().any(|source| {
                capabilities.active.as_ref() != Some(&source.active)
                    || capabilities.control_revision != source.control_revision
            }) {
                return decline(RuntimeApplyResult::status("conflict"));
            }
        }
        if self.gate.is_busy() || !self.selector_operation_is_current(generation, intent) {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        if !capabilities.connected_hot_enabled {
            if self.current_config_snapshot().as_ref() == Some(&candidate) {
                return decline(RuntimeApplyResult::status("unconfirmed"));
            }
            let result = restart_choice(
                &candidate,
                "structuralChange",
                unsupported_runtime_paths(&capabilities),
                generation,
                intent,
            );
            return decline(result);
        }
        if !self.selector_operation_is_current(generation, intent) {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        let typed = match UserConfig::deserialize(&candidate) {
            Ok(value) => value,
            Err(_) => return decline(RuntimeApplyResult::status("rejected")),
        };
        {
            let effective = polaris_config_engine::user_config::rules::project_process_conditions(
                &typed,
                self.helper.platform(),
            );
            if !polaris_config_engine::builder::outbounds::vision_route_targets_valid(&effective) {
                return decline(RuntimeApplyResult::rejected(
                    super::code::VISION_TRANSPORT_UNSUPPORTED,
                    "outbounds.vision.transport",
                ));
            }
            if !runtime_route_targets_valid(&effective) {
                return decline(RuntimeApplyResult::rejected(
                    "INVALID_ROUTE_TARGET",
                    "route.targetServerId",
                ));
            }
        }
        if self
            .validate_required_bind_interfaces(&typed)
            .await
            .is_err()
        {
            return decline(RuntimeApplyResult::rejected(
                super::code::OUTBOUND_INTERFACE_UNAVAILABLE,
                "outbounds.bind_interface",
            ));
        }
        let previous_raw = match self.current_config_snapshot() {
            Some(value) => value,
            None => return decline(RuntimeApplyResult::status("unconfirmed")),
        };
        let Some(mut deps) = self.runtime_host_dns_generation_deps(generation, &baseline.deps)
        else {
            return decline(RuntimeApplyResult::status("unconfirmed"));
        };
        // Ownership is fixed for this running generation. Host DNS enable/disable
        // is handled by the checked host-effect transaction, never an IPC snapshot.
        deps.linux_resolved_external = baseline.deps.linux_resolved_external;
        let local_replace = |path: &str, variant: &str| {
            capabilities.fields.iter().any(|field| {
                field.effective_path == path
                    && field.variant == variant
                    && field.update_class == daemon::RuntimeUpdateClass::LocalReplace as i32
            })
        };
        deps.neighbor_dns_fallback &= local_replace(
            "dns.rules",
            crate::runtime::core_identity::PREDEFINED_NEIGHBOR_SERVER,
        );
        deps.encrypted_dns_fallback &= local_replace(
            "dns.rules",
            crate::runtime::core_identity::ENCRYPTED_DNS_FALLBACK,
        );
        deps.proxy_dns_by_route &= local_replace(
            "dns.proxy_ipv4_only",
            crate::runtime::core_identity::TUN_PROXY_IPV4_ONLY,
        );
        if let Some(endpoint) = baseline.management.as_ref() {
            deps.tailscale_api_port = endpoint.port;
        }
        let previous = UserConfig::deserialize(&previous_raw);
        if let Ok(previous) = &previous {
            let requested =
                polaris_config_engine::user_config::proxy_ports::control_api_port(&typed);
            if requested
                != polaris_config_engine::user_config::proxy_ports::control_api_port(previous)
            {
                deps.tailscale_api_port = requested;
            }
            let platform = Platform::parse(&deps.platform);
            if !dashboard_enabled_on(platform, previous.singbox_dashboard)
                && dashboard_enabled_on(platform, typed.singbox_dashboard)
            {
                deps.dashboard_serve_dir =
                    super::core_binary::resolve_dashboard_serve_dir(self.config.dir());
            }
        }

        let refresh_tailnet = matches!(rule_source_recovery, RuleSourceRecovery::WindowsTailnet);
        deps.observed_tailnet_addresses = self.accepted_tailnet_for_config(
            &previous_raw,
            &candidate,
            &baseline.deps.observed_tailnet_addresses,
            refresh_tailnet.then_some(generation),
        );
        if refresh_tailnet
            && (!typed
                .proxy_mode_type
                .effective_on(self.helper.platform())
                .is_tun()
                || deps.observed_tailnet_addresses == baseline.deps.observed_tailnet_addresses)
        {
            return decline(RuntimeApplyResult::status("skipped"));
        }
        let (log_level, disable_log_file) = super::core_log::log_axes_from_config(&candidate);
        deps.log_level = log_level;
        deps.disable_log_file = disable_log_file;
        deps.node_dns_decoy_override = self.node_dns_decoy_override();
        let Some(mut binding_plan) = self
            .runtime_binding_state
            .lock()
            .ok()
            .map(|state| state.plan.clone())
        else {
            return decline(RuntimeApplyResult::status("unconfirmed"));
        };
        let previous_bindings = binding_plan.bindings.clone();
        let mut protected_binding_plan = None;
        let mut accepted_binding_plan = None;
        let mut binding_plan_advanced = false;
        // This planner's route probes are only trustworthy before TUN startup.
        // Retain accepted physical facts for ordinary graph edits. New automatic
        // targets need a safe pre-TUN plan, never a probe through our own tunnel.
        if typed
            .proxy_mode_type
            .effective_on(self.helper.platform())
            .is_tun()
            && !crate::runtime::route_binding::runtime_binding_targets_reusable(
                &baseline.physical_route_config,
                &typed,
                &binding_plan,
            )
        {
            let proof = match (
                baseline.protected_physical_root.clone(),
                self.network_epoch(),
            ) {
                (Some(owner), Some(epoch))
                    if protected_generated_policy_compatible(
                        &baseline.generated,
                        &baseline.generated,
                    ) =>
                {
                    plan_protected_runtime_bindings(
                        owner,
                        &baseline.physical_route_config,
                        &typed,
                        &binding_plan,
                        generation,
                        epoch,
                    )
                    .await
                    .ok()
                }
                _ => None,
            };
            // Without a protected proof, fail open exactly like startup:
            // new targets dial through Core's auto_detect_interface.
            match proof {
                Some(proof) => {
                    accepted_binding_plan = Some(std::mem::replace(
                        &mut binding_plan,
                        proof.binding_plan().clone(),
                    ));
                    protected_binding_plan = Some(proof);
                }
                None => {
                    binding_plan = fail_open_runtime_binding_plan(
                        &baseline.physical_route_config,
                        &typed,
                        &binding_plan,
                    );
                }
            }
            binding_plan_advanced = true;
        }
        if !self.selector_operation_is_current(generation, intent) {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        let bindings = binding_plan.bindings.clone();
        if baseline.pairing.client_impact_policy_version == CLIENT_IMPACT_POLICY_VERSION
            && deps.network_canary_port.is_none()
            && typed
                .network_profiles
                .iter()
                .any(polaris_config_engine::builder::network_env::has_effective_ssids)
        {
            // Reuse the startup UDP allocator/exclusions; Core still reserves
            // and binds the real socket transactionally, including collision rollback.
            // Allocation failure degrades exactly like startup: this Apply carries no
            // probe listener, the port stays unset, and the next Apply allocates again.
            deps.network_canary_port = self.resolve_network_canary_port(
                &typed,
                polaris_config_engine::user_config::proxy_ports::control_api_port(&typed),
                deps.tailscale_api_port,
                deps.update_in_port.unwrap_or(0),
                deps.subscription_update_in_port.unwrap_or(0),
            );
        }
        let t_candidate = std::time::Instant::now();
        let mut rejected_rule_sources =
            RejectedRuleSource::current_sources(&baseline.rejected_rule_sources, &typed, &deps);
        let preserved_outbounds = match rule_source_recovery {
            RuleSourceRecovery::Retry(_, sources, outbounds) => {
                rejected_rule_sources.extend_from_slice(sources);
                Some(outbounds)
            }
            _ => None,
        };
        let projection = RejectedRuleSource::project(&typed, &rejected_rule_sources);
        let projected = projection.as_ref().unwrap_or(&typed);
        let isolated_builtins: Vec<_> = rejected_rule_sources
            .iter()
            .filter(|source| find_builtin(&source.id).is_some())
            .collect();
        let build = |config, bindings| {
            let isolated = isolated_builtins.iter().map(|source| source.path.clone());
            let generated =
                RejectedRuleSource::isolating_builtins(&deps, isolated.collect(), |deps| {
                    generate_running_candidate(
                        config,
                        deps,
                        bindings,
                        &baseline.generated,
                        baseline.android_mesh_id.as_deref(),
                    )
                });
            let outcome = match generated {
                Ok(outcome) => outcome,
                Err(error) => {
                    let result = match error.split_once(':') {
                        _ if error == INVALID_REASON_SYSTEM_INTERFACE_UNSUPPORTED_PLATFORM => {
                            RuntimeApplyResult::rejected(
                                super::code::SYSTEM_INTERFACE_UNSUPPORTED,
                                "endpoints",
                            )
                        }
                        Some((super::code::NODE_RESOLVER_UNSUPPORTED, _)) => {
                            RuntimeApplyResult::rejected(
                                super::code::NODE_RESOLVER_UNSUPPORTED,
                                "dnsConfig.nodeResolverPool",
                            )
                        }
                        _ => RuntimeApplyResult::status("rejected"),
                    };
                    return Err(Box::new(result));
                }
            };
            let invalid = outcome
                .invalid_nodes
                .iter()
                .find(|node| node.reason != INVALID_REASON_VISION_TRANSPORT);
            // A missing or isolated built-in only stops the rules that use it;
            // its repair notice stays until the file is usable again.
            let (missing_builtin, missing): (Vec<_>, Vec<_>) = outcome
                .pruned_rule_set_tags
                .iter()
                .cloned()
                .chain(isolated_builtins.iter().map(|source| source.id.clone()))
                .partition(|tag| find_builtin(tag).is_some());
            if !missing_builtin.is_empty() {
                self.require_builtin_rule_repair(missing_builtin);
            }
            let rejected = if let Some(node) = invalid {
                Some((node.reason, "outbounds"))
            } else if !missing.is_empty() {
                Some((super::code::RULE_RESOURCES_MISSING, "route.rule_set"))
            } else if outcome.pruned_env_rules.iter().any(|rule| {
                rule.reason
                    != polaris_config_engine::builder::network_env::PRUNE_PROFILE_REF_INVALID
            }) {
                Some((super::code::NETWORK_PROFILE_RULES_PRUNED, "networkProfiles"))
            } else {
                None
            };
            if let Some((code, path)) = rejected {
                return Err(Box::new(RuntimeApplyResult::rejected(code, path)));
            }
            Ok(outcome)
        };
        let generate = |bindings| {
            let mut outcome = build(projected, bindings)?;
            // Keep outbounds referenced by temporarily suppressed rules. Ordinary
            // edits still use their own full candidate and its normal Core CAS.
            if let Some(outbounds) = preserved_outbounds {
                outcome.config.outbounds = outbounds.to_vec();
            } else if projection.is_some() {
                outcome.config.outbounds = build(&typed, bindings)?.config.outbounds;
            }
            super::lan_gateway::check(&mut outcome.config, &deps.platform).map_err(|code| {
                Box::new(RuntimeApplyResult::rejected(
                    code,
                    "inbounds.tun.gateway.forwarding",
                ))
            })?;
            Ok::<_, Box<RuntimeApplyResult>>(outcome)
        };
        let outcome = generate(&bindings)?;
        let candidate_ms = t_candidate.elapsed().as_millis();
        // Compare with the current R projection, not startup defaults, which may
        // have diverged after explicit live selection. Snapshot paths are CAS-bound
        // by the kernel, including automatic URLTest winners.
        let t_previous = std::time::Instant::now();
        let previous_outbounds = {
            let previous = match previous {
                Ok(value) => value,
                Err(_) => return decline(RuntimeApplyResult::status("unconfirmed")),
            };
            let previous_outcome = match generate_running_candidate(
                &previous,
                &baseline.deps,
                &previous_bindings,
                &baseline.generated,
                baseline.android_mesh_id.as_deref(),
            ) {
                Ok(value) => value,
                Err(_) => return decline(RuntimeApplyResult::status("rejected")),
            };
            match serde_json::to_value(previous_outcome.config.outbounds) {
                Ok(value) => value,
                Err(_) => return decline(RuntimeApplyResult::status("rejected")),
            }
        };
        let previous_ms = t_previous.elapsed().as_millis();
        // An authenticated Core Plan alone cannot update the original Android custody.
        #[cfg(target_os = "android")]
        let mut android_runtime_writer = {
            let added: Vec<_> =
                new_tailscale_state_scopes(&baseline.generated, &outcome.config).collect();
            let removed: Vec<_> =
                new_tailscale_state_scopes(&outcome.config, &baseline.generated).collect();
            if self.helper.platform() == Platform::Android
                && (!added.is_empty() || !removed.is_empty())
                && (added.len() <= 1
                    || capabilities
                        .tailscale_hot_features
                        .iter()
                        .any(|feature| feature == "ts-android-multi-add-v1"))
            {
                self.prepare_android_runtime_writer(&added, &removed, &capabilities)
                    .await
                    .map_err(|code| {
                        Box::new(restart_choice(
                            &candidate,
                            code,
                            vec!["endpoints.tailscale".into()],
                            generation,
                            intent,
                        ))
                    })?
            } else {
                None
            }
        };
        #[cfg(target_os = "android")]
        if android_runtime_writer
            .as_ref()
            .is_some_and(|writer| !writer.endpoints.is_empty())
        {
            // This new Plan supersedes a previous unsubmitted
            // Android writer choice before acquiring its path.
            let replaced = {
                let Ok(mut state) = self.runtime_config_apply.lock() else {
                    return decline(RuntimeApplyResult::status("unconfirmed"));
                };
                state.impact.take_if(|choice| {
                    choice.pending.generation == generation
                        && choice
                            .pending
                            .android_runtime_writer
                            .as_ref()
                            .is_some_and(|writer| !writer.staged_sources.is_empty())
                })
            };
            drop(replaced);
        }
        // All connected writers reserve before Plan. Early returns drop an
        // unarmed reservation; only the original receipt can settle an Apply.
        if ensure_userspace_endpoints(baseline.generated.endpoints.as_deref().unwrap_or_default())
            .is_err()
        {
            return decline(restart_choice(
                &candidate,
                "structuralChange",
                vec!["endpoints".into()],
                generation,
                intent,
            ));
        }
        let tailscale_claim = match self.reserve_runtime_tailscale(
            &baseline.generated,
            &outcome.config,
            &capabilities,
            generation,
            #[cfg(target_os = "android")]
            android_runtime_writer.as_ref(),
        ) {
            Ok(claim) => claim,
            Err(TailscaleAdmission::Restart(code)) => {
                return decline(restart_choice(
                    &candidate,
                    code,
                    vec!["endpoints.tailscale.state_directory".into()],
                    generation,
                    intent,
                ));
            }
            Err(TailscaleAdmission::Decline(result)) => return Err(result),
        };
        if tailscale_claim.is_none()
            && new_tailscale_state_scopes(&baseline.generated, &outcome.config)
                .next()
                .is_some()
        {
            return decline(restart_choice(
                &candidate,
                "tailscaleStateScopeRequiresRestart",
                vec!["endpoints.tailscale.state_directory".into()],
                generation,
                intent,
            ));
        }
        #[cfg(target_os = "android")]
        let mut regenerate = false;
        #[cfg(target_os = "android")]
        if let Some(writer) = &mut android_runtime_writer {
            if !writer.endpoints.is_empty() {
                let staged =
                    {
                        let _publication = self.gate.lock_generation_publication();
                        if self.gate.is_busy()
                            || !self.selector_operation_is_current(generation, intent)
                            || !self.runtime_config_baseline.read().is_ok_and(|live| {
                                live.as_ref().is_some_and(|live| {
                                    live.generation == generation
                                        && live.committed_transaction
                                            == baseline.committed_transaction
                                })
                            })
                        {
                            return decline(RuntimeApplyResult::status("conflict"));
                        }
                        writer.endpoints.iter().map(|endpoint| {
                        let replaces_drained_source = tailscale_node_id(endpoint).is_some_and(|id| {
                            tailscale_claim
                                .as_ref()
                                .and_then(|guard| guard.lock().ok())
                                .is_some_and(|guard| guard.reuses_drained_writer(&id))
                        });
                        super::android_rule_assets::AndroidRuleAssets::stage_hot_tailnet_source(
                            self.config.dir(),
                            &writer.target.run_id,
                            &deps,
                            &typed,
                            &baseline.generated,
                            &endpoint.tag,
                            replaces_drained_source,
                        )
                    }).collect::<Result<Vec<_>, _>>()
                    };
                match staged {
                    Ok(staged) => {
                        writer.staged_sources =
                            staged.into_iter().flatten().map(Arc::new).collect();
                        regenerate = !writer.staged_sources.is_empty();
                    }
                    Err(error) => {
                        log::warn!("could not stage Android tailnet source: {error}");
                        return decline(restart_choice(
                            &candidate,
                            "structuralChange",
                            vec!["route.tailnet_source".into()],
                            generation,
                            intent,
                        ));
                    }
                }
            }
        }
        #[cfg(target_os = "android")]
        let outcome = if regenerate {
            generate(&bindings)?
        } else {
            outcome
        };
        // A changed kernel policy cannot inherit the protected proof. Fail open
        // like startup and regenerate without the proof's new bind_interface.
        let outcome = match accepted_binding_plan {
            Some(accepted)
                if !protected_generated_policy_compatible(&baseline.generated, &outcome.config) =>
            {
                protected_binding_plan = None;
                binding_plan = fail_open_runtime_binding_plan(
                    &baseline.physical_route_config,
                    &typed,
                    &accepted,
                );
                generate(&binding_plan.bindings)?
            }
            _ => outcome,
        };
        let network_canary = outcome.network_canary;
        let mut generated = outcome.config;
        generated.polaris_windows_directory = baseline.generated.polaris_windows_directory.clone();
        let mut content = match serde_json::to_value(&generated) {
            Ok(value) => value,
            Err(_) => return decline(RuntimeApplyResult::status("rejected")),
        };
        if inline_custom_rules(&mut content, projected, &deps.custom_rules_dir).is_err() {
            return decline(RuntimeApplyResult::status("rejected"));
        }
        log::debug!(
            "热应用配置生成耗时：候选构建={candidate_ms}ms，运行配置及出站投影={previous_ms}ms"
        );
        // A dormant route is independent of Clash mode. An active split-only
        // route switches to direct selector-first, before the candidate publishes.
        let dormant_mesh_modes = baseline.dormant_mesh_modes();
        let direct = is_direct_selection(typed.effective_selected_server_id());
        if (direct || dormant_mesh_modes && has_compiled_modes(&generated))
            && generated
                .dns
                .as_ref()
                .and_then(|dns| dns.rules.as_ref())
                .is_some_and(|rules| rules.iter().any(|rule| rule.clash_mode.is_some()))
        {
            if !identity_equal(
                capabilities.active.as_ref(),
                baseline.observed_active.as_ref(),
            ) {
                return decline(RuntimeApplyResult::status("conflict"));
            }
            let mode = selected_mode(&typed);
            let Ok(before) = client.get_clash_mode_status().await else {
                return decline(RuntimeApplyResult::status("unconfirmed"));
            };
            if before.mode_list.len() != 2
                || ![NORMAL, MESH_DIRECT]
                    .iter()
                    .all(|mode| before.mode_list.iter().any(|name| name == mode))
            {
                return decline(RuntimeApplyResult::status("unconfirmed"));
            }
            if before.current_mode != mode {
                if host_review_only {
                    return decline(RuntimeApplyResult::status("conflict"));
                }
                if prospective || !offer_confirmation {
                    let mut result = RuntimeApplyResult::status("impactConfirmationRequired");
                    result.reasons.push(RuntimeApplyReason {
                        code: "impactConfirmationRequired",
                        path: "runtime.clash_mode".into(),
                    });
                    return decline(result);
                }
                if !client.captured_transport_live() {
                    return decline(RuntimeApplyResult::status("unconfirmed"));
                }
                let prior = match paired_runtime_capabilities(&client, &baseline.pairing).await {
                    Ok(value) => value,
                    Err(result) => return Err(result),
                };
                if !identity_equal(prior.active.as_ref(), capabilities.active.as_ref())
                    || prior.control_revision != capabilities.control_revision
                {
                    return decline(RuntimeApplyResult::status("conflict"));
                }
                // The accepted single policy is independent of native mode.
                // Align it before restoring mode-specific route/DNS. Core
                // serializes the control write against graph publication.
                let claimed = if let Some(owner) = saved_owner {
                    let automatic =
                        self.automatic_admission_owner(saved_owner, &desired, &candidate);
                    self.try_runtime_saved_commit(automatic, None, |current| {
                        if current != &desired || !self.saved_revision_matches(saved_revision) {
                            return Err(RuntimeClaimError::Rejected);
                        }
                        self.with_runtime_candidate_claim(
                            true,
                            owner.generation,
                            owner.intent,
                            || (),
                        )
                    })
                    .await
                    .is_some()
                } else {
                    self.with_runtime_candidate_claim(false, generation, intent, || ())
                        .is_ok()
                };
                if !claimed {
                    return decline(RuntimeApplyResult::status("conflict"));
                }
                #[cfg(target_os = "ios")]
                if !self
                    .pause_ios_tailnet_writer(generation, None, Some((&before.current_mode, mode)))
                    .await
                {
                    return decline(RuntimeApplyResult::status("unconfirmed"));
                }
                #[cfg(target_os = "ios")]
                if !self.selector_operation_is_current(generation, intent)
                    || !self.saved_revision_matches(saved_revision)
                {
                    return decline(RuntimeApplyResult::status("unconfirmed"));
                }
                // Restored rollback keeps the old graph; otherwise rebuild it.
                let unrestored = || {
                    restart_choice(
                        &candidate,
                        "structuralChange",
                        vec!["runtime.clash_mode".into()],
                        generation,
                        intent,
                    )
                };
                let _write = SELECTOR_WRITE_FENCE.begin().await;
                if dormant_mesh_modes && client.set_clash_mode(mode).await.is_err() {
                    return decline(RuntimeApplyResult::status("unconfirmed"));
                }
                if !dormant_mesh_modes {
                    match self
                        .leave_mesh_direct_before_publish(generation, intent)
                        .await
                    {
                        Ok(plan) => *left = Some((plan, candidate.clone())),
                        Err(true) => return decline(RuntimeApplyResult::status("unconfirmed")),
                        Err(false) => return decline(unrestored()),
                    }
                }
                // The selector write and the mode write each advance the control revision.
                let writes = if left.is_some() { 2 } else { 1 };
                let verified = match paired_runtime_capabilities(&client, &baseline.pairing).await {
                    Ok(latest)
                        if !identity_equal(
                            latest.active.as_ref(),
                            capabilities.active.as_ref(),
                        ) || capabilities.control_revision.checked_add(writes)
                            != Some(latest.control_revision) =>
                    {
                        Err(Box::new(RuntimeApplyResult::status("conflict")))
                    }
                    // The Plan and Apply both fence this exact graph and control
                    // revision, including any competing write after readback.
                    Ok(latest) => match client.get_clash_mode_status().await {
                        Ok(status) if status.current_mode == mode => Ok(latest),
                        _ => Err(Box::new(RuntimeApplyResult::status("unconfirmed"))),
                    },
                    Err(result) => Err(result),
                };
                capabilities = verified?;
            }
        }
        let groups_started_at = Instant::now();
        let groups = match client.first_groups_snapshot().await {
            Ok(groups) => groups,
            Err(_) => return decline(RuntimeApplyResult::status("unconfirmed")),
        };
        let groups_ms = groups_started_at.elapsed().as_millis();
        let selector_intents = match selector_intents(
            &Value::Object(serde_json::Map::from_iter([(
                "outbounds".into(),
                previous_outbounds,
            )])),
            &content,
            &groups,
            self.current_config_snapshot()
                .is_some_and(|v| v.get("autoSelectEnabled").and_then(Value::as_bool) == Some(true))
                && !typed.auto_select_enabled,
        ) {
            Ok(intents) => intents,
            Err(_) => return decline(RuntimeApplyResult::status("rejected")),
        };
        let targets = Arc::new(super::prerequisite::final_targets(&typed, &content));
        let config_content = match serde_json::to_string(&content) {
            Ok(value) => value,
            Err(_) => return decline(RuntimeApplyResult::status("rejected")),
        };
        let mesh_evidence = self.prepare_mesh_route_run(
            outcome.mesh_route_candidates,
            outcome.mesh_route_total_candidate_count,
            outcome.mesh_route_diagnostics_limited,
            outcome.mesh_route_dns_owner_server_id,
            &[],
            &typed,
            &candidate,
            &generated,
            None,
            &config_content,
            generation,
        );
        let tailnet_bindings = self.tailnet_bindings(&candidate, &generated);
        if !self.tailnet_bindings_within_limit(&tailnet_bindings) {
            return decline(RuntimeApplyResult::rejected(
                "RESOURCE_LIMIT_EXCEEDED",
                "route.tailnet_source",
            ));
        }
        let deletion_scope = if prospective {
            // The candidate has no deferred journal entries until its exact CAS.
            Vec::new()
        } else {
            match self.config.runtime_deletion_scope(
                &desired,
                &self.current_config_snapshot().unwrap_or(Value::Null),
                &candidate,
            ) {
                Ok(scope) => scope,
                Err(_) => return decline(RuntimeApplyResult::status("conflict")),
            }
        };
        let plan_started_at = Instant::now();
        let plan_request =
            |caps: &daemon::RuntimeCapabilities, config_content| daemon::PlanRuntimeConfigRequest {
                contract_version: 1,
                expected: caps.active.clone(),
                config_content,
                // Omission inherits the kernel's immutable startup overrides.
                overrides: None,
                expected_control_revision: caps.control_revision,
                selector_intents: selector_intents.clone(),
                client_impact_policy_version: baseline.pairing.client_impact_policy_version,
            };
        let mut plan = client
            .plan_runtime_config(plan_request(&capabilities, config_content))
            .await;
        // A managed source can advance the graph during Plan without changing
        // its configuration or selector controls. Only owners of saved
        // selections or of the exact built-in files may retry.
        let saved_selection =
            previous_raw.get("selectedServerId") != candidate.get("selectedServerId");
        let builtin_repair_is_current = || {
            selector_intents.is_empty()
                && matches!(rule_source_recovery, RuleSourceRecovery::BuiltinRepair(files, _)
                if !files.is_empty() && files.iter().all(|(path, stamp)| {
                    stamp.is_some() && RuleResourceStamp::read(path) == *stamp
                }))
                && self.selector_operation_is_current(generation, intent)
                && self.current_config_snapshot().as_ref() == Some(&previous_raw)
                && self
                    .config
                    .with_current(|current| current == &desired)
                    .unwrap_or(false)
        };
        let replan_owner_is_current = || {
            (saved_selection && saved_owner.is_some_and(|owner| owner.is_current(self)))
                || builtin_repair_is_current()
        };
        let stale_plan = match &plan {
            Err(RuntimeConfigError::Call(polaris_singbox_grpc::ClientError::Status(status))) => {
                status.code() == polaris_singbox_grpc::tonic::Code::FailedPrecondition
            }
            Ok(plan) => {
                plan.contract_version == 1
                    && !plan.applicable
                    && !plan.no_op
                    && plan.plan_id.is_empty()
                    && plan.transaction_id.is_empty()
                    && matches!(plan.errors.as_slice(), [error] if {
                        let failure = (error.code.as_str(), error.effective_path.as_str());
                        failure == ("STALE_REVISION", "route.rule_set")
                            || (saved_selection && failure == ("STALE_SELECTION", "outbounds"))
                    })
            }
            Err(_) => false,
        };
        if stale_plan && refresh_tailnet {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        if stale_plan
            && !prospective
            && replan_owner_is_current()
            && client.captured_transport_live()
        {
            let advanced = paired_runtime_capabilities(&client, &baseline.pairing)
                .await
                .ok()
                .filter(|latest| {
                    latest.control_revision == capabilities.control_revision
                        && latest
                            .active
                            .as_ref()
                            .zip(capabilities.active.as_ref())
                            .is_some_and(|(new, old)| {
                                new.incarnation == old.incarnation
                                    && new.effective_digest == old.effective_digest
                                    && new.applied_revision > old.applied_revision
                            })
                        && replan_owner_is_current()
                        && !self.gate.is_busy()
                        && client.captured_transport_live()
                });
            if let (Some(latest), Ok(config_content)) = (advanced, serde_json::to_string(&content))
            {
                log::info!("runtime config replanned after a same-config graph publication");
                capabilities = latest;
                plan = client
                    .plan_runtime_config(plan_request(&capabilities, config_content))
                    .await;
                if matches!(rule_source_recovery, RuleSourceRecovery::BuiltinRepair(..))
                    && !builtin_repair_is_current()
                {
                    return decline(RuntimeApplyResult::status("conflict"));
                }
            }
        }
        let plan = match plan {
            Ok(value) => value,
            // Core rejects a stale expected identity before planning; that is the
            // same identity conflict as a mismatched reply. Timeouts stay unknown.
            Err(RuntimeConfigError::Call(polaris_singbox_grpc::ClientError::Status(status)))
                if status.code() == polaris_singbox_grpc::tonic::Code::FailedPrecondition =>
            {
                return decline(RuntimeApplyResult::status("conflict"));
            }
            Err(_) => return decline(RuntimeApplyResult::status("unconfirmed")),
        };
        log::debug!(
            "runtime config plan timing: groups_ms={groups_ms} plan_ms={} errors={}",
            plan_started_at.elapsed().as_millis(),
            plan.errors.len()
        );
        if plan.contract_version != 1
            || plan.client_impact_policy_version != baseline.pairing.client_impact_policy_version
            || (plan.impact_confirmation_required
                && plan.client_impact_policy_version != CLIENT_IMPACT_POLICY_VERSION)
            || !identity_equal(plan.expected.as_ref(), capabilities.active.as_ref())
            || plan.expected_control_revision != capabilities.control_revision
            || !self.selector_operation_is_current(generation, intent)
            || !self.saved_revision_matches(saved_revision)
        {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        if !runtime_plan_impacts_supported(&plan) {
            let mut result = RuntimeApplyResult::status("unconfirmed");
            result.reasons.push(RuntimeApplyReason {
                code: "UNSUPPORTED_RUNTIME_IMPACT",
                path: "runtime.impacts".into(),
            });
            return decline(result);
        }
        if !plan.applicable {
            let required = crate::runtime::geo_seed::required_builtin_rule_tags(&typed);
            let missing_builtin: BTreeSet<_> = plan
                .errors
                .iter()
                .filter_map(|error| {
                    if !matches!(
                        error.code.as_str(),
                        "INVALID_SOURCE" | "INVALID_SOURCE_VERSION" | "SOURCE_READ_FAILED"
                    ) {
                        return None;
                    }
                    let index = error
                        .effective_path
                        .strip_prefix("route.rule_set[")?
                        .strip_suffix(']')?
                        .parse::<usize>()
                        .ok()?;
                    let source = content.pointer("/route/rule_set")?.as_array()?.get(index)?;
                    let tag = source.get("tag")?.as_str()?;
                    if !required.contains(tag) || source.get("type")?.as_str()? != "local" {
                        return None;
                    }
                    let path = PathBuf::from(source.get("path")?.as_str()?);
                    let builtin = find_builtin(tag)?;
                    (path == Path::new(&deps.runtime_rules_dir).join(builtin.file_name))
                        .then(|| tag.to_owned())
                })
                .collect();
            #[cfg(target_os = "android")]
            if android_runtime_writer
                .as_ref()
                .is_some_and(|writer| writer.core_writer_limit(&plan.errors))
            {
                return decline(restart_choice(
                    &candidate,
                    ANDROID_TAILSCALE_WRITER_LIMIT,
                    vec!["endpoints.tailscale".into()],
                    generation,
                    intent,
                ));
            }
            #[cfg(target_os = "android")]
            if android_runtime_writer.as_ref().is_some_and(|writer| {
                writer
                    .endpoints
                    .iter()
                    .any(|endpoint| android_writer_advisory_unavailable(&plan, &endpoint.tag))
            }) {
                return decline(RuntimeApplyResult::status("unconfirmed"));
            }
            // A resource rejection can precede Core's endpoint impact checks.
            // A recursive resource Plan must not reacquire this candidate's writer.
            let reserved_tailscale_owner = tailscale_claim.is_some();
            #[cfg(target_os = "android")]
            let reserved_tailscale_owner = reserved_tailscale_owner
                || android_runtime_writer
                    .as_ref()
                    .is_some_and(|writer| !writer.staged_sources.is_empty());
            // Core reports the first rejected source of a Plan. A retry that
            // reaches the next damaged source isolates it with the earlier ones.
            let isolation = match rule_source_recovery {
                RuleSourceRecovery::Observed(observed) => {
                    Some((observed, &[][..], &generated.outbounds[..]))
                }
                RuleSourceRecovery::Retry(observed, isolated, outbounds) => {
                    Some((observed, isolated, outbounds))
                }
                _ => None,
            };
            if let Some((observed, isolated, outbounds)) = isolation {
                if !reserved_tailscale_owner && capabilities.active == baseline.observed_active {
                    if let Some(source) = RejectedRuleSource::from_plan(
                        &plan,
                        &content,
                        &typed,
                        &baseline.generated,
                        &deps,
                        observed,
                    )
                    .filter(|source| isolated.iter().all(|earlier| earlier.id != source.id))
                    {
                        let sources = [isolated, &[source]].concat();
                        let retried = Box::pin(self.prepare_runtime_candidate_inner(
                            candidate,
                            expected_desired,
                            saved_owner,
                            offer_confirmation,
                            prospective,
                            auto_rebuild,
                            RuleSourceRecovery::Retry(observed, &sources, outbounds),
                            host_review_only,
                            left,
                        ))
                        .await;
                        return match retried {
                            Err(result)
                                if matches!(
                                    result.status,
                                    "restartRequired" | "impactConfirmationRequired"
                                ) =>
                            {
                                decline(RuntimeApplyResult::rejected_plan(&plan.errors))
                            }
                            result => result,
                        };
                    }
                }
            }
            // A built-in Core rejected stops matching like a missing one when
            // the file reconcile can isolate it above; otherwise it needs repair.
            if !missing_builtin.is_empty() {
                self.require_builtin_rule_repair(missing_builtin.into_iter().collect());
                return decline(RuntimeApplyResult::rejected(
                    super::code::BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED,
                    "route.rule_set",
                ));
            }
            let paths: Vec<String> = plan
                .impacts
                .iter()
                .filter(|i| i.update_class == daemon::RuntimeUpdateClass::RestartRequired as i32)
                .map(|i| i.effective_path.clone())
                .collect();
            let result = if paths.is_empty() {
                RuntimeApplyResult::rejected_plan(&plan.errors)
            } else {
                restart_choice(&candidate, "structuralChange", paths, generation, intent)
            };
            return decline(result);
        }
        if matches!(rule_source_recovery, RuleSourceRecovery::Retry(..))
            && !rule_source_impacts_only(&plan)
        {
            return decline(RuntimeApplyResult::status("rejected"));
        }
        #[cfg(target_os = "android")]
        if android_runtime_writer.is_some() && plan.no_op {
            return decline(RuntimeApplyResult::status("unconfirmed"));
        }
        if plan.plan_id.is_empty()
            || plan.transaction_id.is_empty()
            || plan.candidate_digest.is_empty()
            || plan.impact_digest.is_empty()
            || !plan.errors.is_empty()
        {
            return decline(RuntimeApplyResult::status("rejected"));
        }
        if host_retry_only && !plan.no_op {
            return decline(RuntimeApplyResult::status("conflict"));
        }
        let target_api = ApiEndpoint::from_generated(&generated);
        let api_generation_handoff = plan.client_impact_policy_version
            == CLIENT_IMPACT_POLICY_VERSION
            && plan.impacts.iter().any(|impact| {
                impact.effective_path == "services"
                    && impact.update_class == daemon::RuntimeUpdateClass::LocalReplace as i32
                    && impact.reconnect_required
                    && impact
                        .affected_session_classes
                        .iter()
                        .any(|class| class == "api_generation_handoff_v1")
            });
        let api_handoff = if target_api != baseline.management || api_generation_handoff {
            if host_review_only {
                return decline(RuntimeApplyResult::status("conflict"));
            }
            if prospective {
                let mut result = RuntimeApplyResult::status("impactConfirmationRequired");
                result.reasons.push(RuntimeApplyReason {
                    code: "impactConfirmationRequired",
                    path: "services.api".into(),
                });
                return decline(result);
            }
            if baseline
                .control
                .as_ref()
                .is_none_or(|client| !client.captured_transport_live())
            {
                return decline(RuntimeApplyResult::status("unconfirmed"));
            }
            let Some(target) = target_api else {
                return decline(RuntimeApplyResult::status("rejected"));
            };
            if target.host != "127.0.0.1" {
                let result = restart_choice(
                    &candidate,
                    "structuralChange",
                    vec!["services.api.listen".into()],
                    generation,
                    intent,
                );
                return decline(result);
            }
            let same_endpoint_dashboard_toggle =
                api_generation_handoff && baseline.management.as_ref() == Some(&target);
            let Some(projection) = self
                .api_saved_projection_for(&candidate, &baseline, same_endpoint_dashboard_toggle)
                .filter(|projection| projection.targets == targets)
            else {
                let result = restart_choice(
                    &candidate,
                    "structuralChange",
                    vec!["services.api.recipe".into()],
                    generation,
                    intent,
                );
                return decline(result);
            };
            Some(Arc::new(ApiChannelHandoff::new(
                client.clone(),
                target,
                baseline.api_epoch.clone(),
                Some(projection),
            )))
        } else {
            None
        };
        if self
            .runtime_config_apply
            .lock()
            .is_ok_and(|state| state.requires_regeneration_owner_restart(generation, &plan))
        {
            // A NoOp ticket has no persistence tail of its own and cannot borrow
            // the superseded original owner's reload/namespace acknowledgement.
            return decline(restart_choice(
                &candidate,
                "regenerationOwnerRequiresRestart",
                vec!["runtime.persistence.owner".into()],
                generation,
                intent,
            ));
        }
        let host_plan = match self.prepare_runtime_host_effects(
            &candidate,
            &self.current_config_snapshot().unwrap_or(Value::Null),
            generation,
            intent,
            !plan.no_op,
        ) {
            Ok(plan) => plan,
            Err(result) if result.restart_required => {
                let paths = result
                    .reasons
                    .iter()
                    .map(|reason| reason.path.clone())
                    .collect();
                let mut choice = restart_choice(
                    &candidate,
                    "hostEffectsRequireRestart",
                    paths,
                    generation,
                    intent,
                );
                choice.reasons = result.reasons;
                return decline(choice);
            }
            Err(result) => return decline(*result),
        };
        let pending = PendingOperation {
            host_plan: Some(host_plan),
            api_handoff,
            pairing: baseline.pairing.clone(),
            desired,
            saved_revision,
            deletion_scope,
            physical_route_config: if binding_plan_advanced {
                typed.clone()
            } else {
                baseline.physical_route_config.clone()
            },
            protected_physical_root: baseline.protected_physical_root.clone(),
            protected_binding_plan,
            rejected_rule_sources: rejected_rule_sources.into(),
            #[cfg(target_os = "android")]
            android_runtime_writer,
            tailscale_claim,
            tailscale_replay: None,
            left_mesh_direct: left.as_ref().map(|(plan, _)| plan.clone()),
            generation,
            intent,
            candidate,
            typed,
            generated,
            targets,
            deps,
            plan,
            network_canary,
            published: false,
            rejection_feedback: RuntimeApplyRejectionFeedback::None,
            auto_rebuild,
            binding_plan,
            mesh_evidence,
            tailnet_suspended_token: None,
            tailnet_bindings,
        };
        let core_confirmation = runtime_plan_needs_local_confirmation(
            &pending.plan,
            super::lan_gateway::forwarding_form_switch(
                &baseline.generated.inbounds,
                &pending.generated.inbounds,
            ),
        );
        if host_review_only {
            if core_confirmation
                || pending.host_plan.as_ref().is_none_or(|plan| {
                    plan.strategy != host_effects::HostEffectStrategy::HostOnly
                        || plan.effects.is_empty()
                })
            {
                return decline(RuntimeApplyResult::status("conflict"));
            }
            return decline(self.prepare_runtime_impact_choice(pending));
        }
        let host_confirmation = pending.host_plan.as_ref().is_some_and(|plan| {
            if offer_confirmation {
                plan.effects
                    .iter()
                    .any(|effect| effect.before_digest != effect.target_digest)
            } else {
                // Even matching physical facts can carry a host controller
                // recipe. Save authorizes the Core graph only.
                !plan.effects.is_empty()
            }
        });
        if core_confirmation || host_confirmation {
            if !offer_confirmation {
                let mut result = RuntimeApplyResult::status("impactConfirmationRequired");
                result.reasons.extend(
                    [
                        (core_confirmation, "runtime.impacts"),
                        (host_confirmation, "host.effects"),
                    ]
                    .into_iter()
                    .filter(|(required, _)| *required)
                    .map(|(_, path)| RuntimeApplyReason {
                        code: "impactConfirmationRequired",
                        path: path.into(),
                    }),
                );
                return decline(result);
            }
            return decline(self.prepare_runtime_impact_choice(pending));
        }
        Ok((client, pending))
    }

    /// Saved writer callbacks cannot wait for a lifecycle or selector owner:
    /// other native controllers can hold those owners while claiming saved D.
    fn with_runtime_candidate_claim<T>(
        &self,
        saved_fenced: bool,
        generation: u64,
        intent: u64,
        claim: impl FnOnce() -> T,
    ) -> Result<T, RuntimeClaimError> {
        if !self.selector_intent_is_current(intent) {
            return Err(RuntimeClaimError::Rejected);
        }
        let claim_intent = |current_intent| {
            if current_intent != intent {
                return Err(RuntimeClaimError::Rejected);
            }
            if saved_fenced {
                let _publication = self
                    .gate
                    .try_lock_generation_publication()
                    .ok_or(RuntimeClaimError::Contended)?;
                match self.gate.try_generation_activity() {
                    Some((actual, false)) if actual == generation => Ok(claim()),
                    Some(_) => Err(RuntimeClaimError::Rejected),
                    None => Err(RuntimeClaimError::Contended),
                }
            } else {
                let _publication = self.gate.lock_generation_publication();
                (self.gate.generation() == generation && !self.gate.is_busy())
                    .then(claim)
                    .ok_or(RuntimeClaimError::Rejected)
            }
        };
        if saved_fenced {
            self.selector_reconcile
                .try_with_intent_claim(claim_intent)
                .ok_or(RuntimeClaimError::Contended)?
        } else {
            self.selector_reconcile.with_intent_claim(claim_intent)
        }
    }

    fn is_automatic_edit_owner(&self, owner: StagedSaveOwner) -> bool {
        self.runtime_config_apply.lock().is_ok_and(|state| {
            state
                .automatic_edit
                .is_some_and(|(current, _)| current == owner)
        })
    }

    fn automatic_admission_owner(
        &self,
        owner: Option<StagedSaveOwner>,
        desired: &Value,
        candidate: &Value,
    ) -> Option<StagedSaveOwner> {
        let owner = owner?;
        if self.is_automatic_edit_owner(owner) {
            return Some(owner);
        }
        let selected = desired.get("selectedServerId").and_then(Value::as_str)?;
        (candidate.get("selectedServerId").and_then(Value::as_str) == Some(selected)
            && owner.is_current(self)
            && self
                .executing_automatic_selection(selected, owner.revision)
                .is_some())
        .then_some(owner)
    }

    async fn try_runtime_saved_commit<T>(
        &self,
        retry_owner: Option<StagedSaveOwner>,
        plan_expiry: Option<i64>,
        commit: impl FnMut(&Value) -> Result<T, RuntimeClaimError>,
    ) -> Option<T> {
        let Some(owner) = retry_owner else {
            return self.config.try_with_saved_commit(commit).ok()?.ok();
        };
        self.try_owned_runtime_saved_commit(
            owner.generation,
            owner.intent,
            Some(owner.revision),
            plan_expiry,
            commit,
        )
        .await
    }

    async fn try_owned_runtime_saved_commit<T>(
        &self,
        generation: u64,
        intent: u64,
        saved_revision: Option<u64>,
        plan_expiry: Option<i64>,
        mut commit: impl FnMut(&Value) -> Result<T, RuntimeClaimError>,
    ) -> Option<T> {
        let deadline = tokio::time::Instant::now() + HOT_EDIT_WRITER_RETRY_LIMIT;
        loop {
            if !self.saved_revision_matches(saved_revision)
                || !self.selector_intent_is_current(intent)
                || !self.core_running()
                || self
                    .gate
                    .try_generation_activity()
                    .is_some_and(|state| state != (generation, false))
                || plan_expiry.is_some_and(|expiry| !runtime_plan_ticket_is_live(expiry))
            {
                return None;
            }
            match self.config.try_with_saved_commit_classified(&mut commit) {
                Ok(Ok(result)) => return Some(result),
                Ok(Err(RuntimeClaimError::Contended)) | Err(SavedCommitError::WriterBusy) => {
                    // Neither contention path ran the protected action. In
                    // particular, admission has not sent Apply to Core.
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        return None;
                    }
                    tokio::time::sleep_until((now + HOT_EDIT_WRITER_RETRY_INTERVAL).min(deadline))
                        .await;
                }
                Ok(Err(RuntimeClaimError::Rejected)) | Err(_) => return None,
            }
        }
    }

    async fn execute_prepared_runtime_candidate(
        self: &Arc<Self>,
        client: Arc<SingBoxApiClient>,
        mut pending: PendingOperation,
        confirmation: Option<String>,
        offer_confirmation: bool,
        replans_left: u8,
    ) -> RuntimeApplyResult {
        let generation = pending.generation;
        let intent = pending.intent;
        if self.runtime_host_execution_in_flight() {
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        }
        let expected_confirmation = confirmation.as_ref().and_then(|token| {
            self.runtime_config_apply.lock().ok().and_then(|state| {
                state
                    .impact
                    .as_ref()
                    .filter(|choice| &choice.token == token)
                    .map(|choice| (choice.running.clone(), choice.saved_revision))
            })
        });
        if confirmation.is_some() && expected_confirmation.is_none() {
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        }
        // Controller facts are read with no ledger/publication lock held. The
        // retained OS owner rechecks its exact execution under controller locks.
        if pending
            .host_plan
            .as_ref()
            .is_some_and(|plan| !self.runtime_host_facts_match(plan))
        {
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        }
        if !self.verify_prepared_physical_bindings(&pending).await {
            if !offer_confirmation && (!pending.auto_rebuild || pending.saved_revision.is_none()) {
                return self.remember_runtime_result(RuntimeApplyResult::status("restartRequired"));
            }
            return self.remember_runtime_result(self.restart_choice_at_revision(
                &pending.candidate,
                "structuralChange",
                vec!["outbounds.physical_route_binding".into()],
                generation,
                intent,
                pending.saved_revision,
            ));
        }
        if !pending.rejected_rule_sources_are_current() {
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        }
        if pending.plan.no_op {
            return self
                .execute_runtime_host_only(&client, pending, confirmation.as_deref())
                .await;
        }
        // The graph may move the subscription egress: revoke forced fetches before Core sees it
        // and keep new ones out until the receipt is settled and published.
        let egress_write = SELECTOR_WRITE_FENCE.begin().await;
        // Pause a binding-changing writer BEFORE the RPC. Unknown completion
        // keeps it paused; a verified unapplied rejection alone may resume it.
        let mut tailnet_limited = false;
        let mut tailnet_notice_revoked = false;
        let mut native_limited = false;
        let saved_revision = pending.saved_revision.or(expected_confirmation
            .as_ref()
            .map(|(_, revision)| *revision));
        let automatic = self.automatic_admission_owner(
            pending.staged_save_owner(),
            &pending.desired,
            &pending.candidate,
        );
        let plan_expiry = pending.plan.expires_at_unix_milli;
        let mut admitted_saved_revision = 0;
        let admit = |desired: &Value| {
            if desired != &pending.desired || !self.saved_revision_matches(saved_revision) {
                return Err(RuntimeClaimError::Rejected);
            }
            self.with_runtime_candidate_claim(saved_revision.is_some(), generation, intent, || {
                if (automatic.is_some() && !runtime_plan_ticket_is_live(plan_expiry))
                    || !self.protected_runtime_publication_current(&pending)
                    || expected_confirmation.as_ref().is_some_and(|(running, _)| {
                        self.current_config_snapshot().as_ref() != Some(running)
                    })
                {
                    return false;
                }
                // STATUS may have grown H during Plan. Check the final canonical
                // source before pausing the writer and admitting the Apply RPC.
                if !self.tailnet_bindings_within_limit(&pending.tailnet_bindings) {
                    tailnet_limited = true;
                    return false;
                }
                let Ok(mut state) = self.runtime_config_apply.lock() else {
                    return false;
                };
                if state.host.has_in_flight() {
                    return false;
                }
                if !state.native_retirement_capacity_available() {
                    native_limited = true;
                    return false;
                }
                if confirmation.as_deref().is_some_and(|token| {
                    !state.impact.as_ref().is_some_and(|choice| {
                        choice.token == token
                            && choice.pending.plan.plan_id == pending.plan.plan_id
                            && choice.pending.plan.impact_digest == pending.plan.impact_digest
                    })
                }) {
                    return false;
                }
                pending.tailnet_suspended_token = self
                    .suspend_tailnet_context(&pending.tailnet_bindings)
                    .map(|(token, revoked)| {
                        tailnet_notice_revoked = revoked;
                        token
                    });
                admitted_saved_revision = self.config.saved_revision();
                state.pending = Some(pending.clone());
                state.restart = None;
                state.impact = None;
                true
            })
        };
        let admitted = if saved_revision.is_some() {
            self.try_runtime_saved_commit(automatic, Some(plan_expiry), admit)
                .await
        } else {
            self.config.with_current(admit).ok().and_then(Result::ok)
        }
        .unwrap_or(false);
        if !admitted {
            let mut result = RuntimeApplyResult::status(if tailnet_limited {
                "rejected"
            } else {
                "conflict"
            });
            if automatic.is_some() {
                result.core_state = Some("unchanged");
            }
            if native_limited {
                result.reasons.push(RuntimeApplyReason {
                    code: "RESOURCE_LIMIT_EXCEEDED",
                    path: "runtime.retirement".into(),
                });
            }
            if tailnet_limited {
                result.reasons.push(RuntimeApplyReason {
                    code: "RESOURCE_LIMIT_EXCEEDED",
                    path: "route.tailnet_source".into(),
                });
            }
            return self.remember_runtime_result(result);
        }
        if tailnet_notice_revoked {
            super::tailnet_rules::notify_tailnet_reconnect_changed();
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            #[cfg(target_os = "ios")]
            let native_writer_paused = self
                .pause_ios_tailnet_writer(
                    generation,
                    Some((&pending.generated, &pending.typed)),
                    None,
                )
                .await;
            #[cfg(target_os = "android")]
            let native_writer_paused = true;
            let restored = native_writer_paused
                && self
                    .restore_mobile_tailnet_before_tun_change(generation, &pending.generated)
                    .await;
            if !self.selector_operation_is_current(generation, intent)
                || !self.saved_revision_matches(saved_revision)
            {
                let _ = self.release_unapplied_runtime_pending(&pending);
                return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
            }
            if !restored {
                if !self.release_unapplied_runtime_pending(&pending) {
                    return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
                }
                return self.remember_runtime_result(
                    if offer_confirmation
                        || (pending.auto_rebuild && pending.saved_revision.is_some())
                    {
                        self.restart_choice_at_revision(
                            &pending.candidate,
                            "structuralChange",
                            vec!["inbounds.tun.route_exclude_address".into()],
                            generation,
                            intent,
                            pending.saved_revision,
                        )
                    } else {
                        RuntimeApplyResult::status("restartRequired")
                    },
                );
            }
        }
        let apply_started_at = Instant::now();
        // Arm last: from here only a receipt or a Stop proof may settle it.
        if !self.arm_tailscale_claim(&pending) {
            let _ = self.release_unapplied_runtime_pending(&pending);
            return self.remember_runtime_result(tailscale_claim_unknown());
        }
        #[cfg(target_os = "android")]
        if let Some(writer) = pending.android_runtime_writer.as_ref() {
            for source in &writer.staged_sources {
                source.submitted();
            }
        }
        // Core replaces a renamed Windows TUN inside this commit. Keep both names
        // out of the network watcher until the receipt settles.
        let tun_rename = self.runtime_binding_state.lock().ok().and_then(|state| {
            let (old, new) = super::route_replan::windows_tun_rename(
                polaris_helper_proto::Platform::current(),
                state
                    .managed_tun_interface
                    .as_ref()
                    .and_then(super::route_replan::ExitInterfaceId::alias),
                &pending.typed,
            )?;
            state.watcher_tun_aliases.begin_rename(&old, &new);
            Some((Arc::clone(&state.watcher_tun_aliases), old, new))
        });
        let result = client
            .apply_runtime_config(daemon::ApplyRuntimeConfigRequest {
                contract_version: 1,
                transaction_id: pending.plan.transaction_id.clone(),
                plan_id: pending.plan.plan_id.clone(),
                expected: pending.plan.expected.clone(),
                candidate_digest: pending.plan.candidate_digest.clone(),
                accepted_impact_digest: pending.plan.impact_digest.clone(),
                expected_control_revision: pending.plan.expected_control_revision,
            })
            .await;
        let rpc_finished_at = Instant::now();
        let transaction_id = pending.plan.transaction_id.clone();
        // Core returns fixed error codes/messages here; RPC errors carry no node config.
        let core_outcome = match &result {
            Ok(operation) => format!(
                "state={:?} errors={:?}",
                daemon::RuntimeOperationState::try_from(operation.state),
                operation
                    .errors
                    .iter()
                    .map(|error| (&error.code, &error.message))
                    .collect::<Vec<_>>()
            ),
            Err(error) => format!("rpcError={error}"),
        };
        let in_progress = result.as_ref().is_ok_and(|operation| {
            matches!(
                daemon::RuntimeOperationState::try_from(operation.state),
                Ok(daemon::RuntimeOperationState::Preparing
                    | daemon::RuntimeOperationState::AbortingUnapplied)
            )
        });
        let mut result = match result {
            Ok(operation) => {
                match self
                    .acknowledge_regeneration_owner(&pending, operation)
                    .await
                {
                    Ok(operation) => {
                        self.settle_runtime_operation_with_physical_verification(
                            &pending, operation,
                        )
                        .await
                    }
                    Err(error) => *error,
                }
            }
            Err(_) => Box::pin(self.reconcile_runtime_operation(&client, &pending)).await,
        };
        // An unsettled receipt keeps both names until it settles or the session ends.
        if let Some((aliases, old, new)) = tun_rename.filter(|_| !in_progress) {
            let committed = matches!(
                result.status,
                "hotApplied" | "hotDurabilityPending" | "applied"
            );
            aliases.finish_rename(if committed { &old } else { &new });
            if committed {
                let fingerprint = self.observe_network_interfaces().await;
                if let Ok(mut state) = self.runtime_binding_state.lock() {
                    state.managed_tun_interface =
                        super::route_replan::ExitInterfaceId::from_alias(&new);
                    if fingerprint.is_some() {
                        state.interface_fingerprint = fingerprint;
                    }
                }
            }
        }
        // Whatever the receipt did not settle stays owned until Stop (I3).
        self.settle_tailscale_claim(&pending, Settle::Unknown);
        drop(egress_write);
        log::info!(
            "runtime config apply settled: status={} reasons={:?} core={core_outcome} rpc_ms={} settle_ms={}",
            result.status,
            result.reasons,
            (rpc_finished_at - apply_started_at).as_millis(),
            rpc_finished_at.elapsed().as_millis(),
        );
        let owner = StagedSaveOwner {
            generation,
            intent,
            revision: admitted_saved_revision,
        };
        let precondition_rejected = result.plan_precondition_rejected();
        if replans_left > 0 && precondition_rejected && owner.is_current(self) {
            // Retry this saved edit with a fresh plan, never resend its Apply.
            // Keep intermediate rejections out of the pending-change UI.
            let attempt = u64::from(RUNTIME_APPLY_REPLANS - replans_left + 1);
            tokio::time::sleep(Duration::from_millis(100 * attempt)).await;
            let rejection_feedback = pending.rejection_feedback;
            return match Box::pin(self.prepare_runtime_candidate(
                pending.candidate,
                Some(&pending.desired),
                Some(owner),
                offer_confirmation,
                false,
                pending.auto_rebuild,
                RuleSourceRecovery::Disabled,
            ))
            .await
            {
                Ok((client, mut pending)) => {
                    pending.rejection_feedback = rejection_feedback;
                    Box::pin(self.execute_prepared_runtime_candidate(
                        client,
                        pending,
                        None,
                        offer_confirmation,
                        replans_left - 1,
                    ))
                    .await
                }
                Err(result) => self.remember_runtime_result(*result),
            };
        }
        let abort_needs_observation = result
            .reasons
            .iter()
            .any(|reason| matches!(reason.code, "ABORTING_UNAPPLIED" | "ABORTED_DEGRADED"));
        let tailscale_receipt = pending.tailscale_claim.is_some();
        if result.status == "unconfirmed"
            && (in_progress || abort_needs_observation || tailscale_receipt)
            || tailscale_receipt && result.awaits_app_durability()
        {
            result.tracked_selection_pending = matches!(
                pending.rejection_feedback,
                RuntimeApplyRejectionFeedback::SelectedExit(_)
            );
            // Core still owns this transaction and has no completion callback.
            // Re-read only its original receipt; ABORTED_UNAPPLIED releases
            // pending so the next edit can plan. The task ends with the
            // generation, a settled status or the bounded deadline.
            let me = Arc::clone(self);
            let transaction_id = transaction_id.clone();
            let tailscale_claim = pending.tailscale_claim.clone();
            let auto_rebuild = pending.auto_rebuild;
            if let Ok(mut state) = self.runtime_config_apply.lock() {
                state.unsettled_polls += 1;
            }
            tokio::spawn(async move {
                let _poll = UnsettledPoll(Arc::clone(&me));
                let deadline = Instant::now() + Duration::from_secs(60);
                let mut delay = Duration::from_secs(1);
                loop {
                    tokio::time::sleep(delay).await;
                    if me.gate.generation() != generation {
                        return;
                    }
                    let settled = me
                        .runtime_apply_status_inner(transaction_id.clone(), Some((owner, deadline)))
                        .await;
                    if auto_rebuild && settled.restart_confirmation.is_some() {
                        let origin = TailscaleRebuildOrigin::Transaction {
                            id: transaction_id.clone(),
                            replay: settled.tailscale_replay,
                        };
                        let result =
                            Box::pin(me.apply_required_restart_from(settled, Some(origin))).await;
                        log::info!(
                            "runtime abort recovery: status={} transaction={transaction_id}",
                            result.status
                        );
                        return;
                    }
                    if settled.status != "unconfirmed"
                        && !(tailscale_receipt && settled.awaits_app_durability())
                    {
                        log::info!(
                            "runtime config transaction reconciled: status={} reasons={:?}",
                            settled.status,
                            settled.reasons,
                        );
                        return;
                    }
                    if Instant::now() >= deadline {
                        log::warn!(
                            "runtime config transaction still unsettled after bounded reconcile"
                        );
                        // Nobody will learn whether its removals committed:
                        // a re-add now rebuilds instead of waiting forever (Q1).
                        if settled.status == "unconfirmed" {
                            me.observe_tailscale_retirement(tailscale_claim.as_ref(), "UNKNOWN");
                        }
                        return;
                    }
                    delay = (delay * 2).min(Duration::from_secs(8));
                }
            });
        }
        result.transaction_id = Some(transaction_id);
        result.runtime_generation = Some(generation);
        result.selection_intent_generation = Some(intent);
        let result = self.remember_runtime_result(result);
        // The last Apply already admitted this saved revision. Recheck its owner
        // for feedback without waiting on another writer that may only be preparing.
        if pending.rejection_feedback == RuntimeApplyRejectionFeedback::ConfigBroadcast
            && replans_left == 0
            && precondition_rejected
        {
            self.report_saved_config_rejection(owner, &result);
        }
        result
    }

    async fn reconcile_runtime_operation(
        self: &Arc<Self>,
        client: &SingBoxApiClient,
        pending: &PendingOperation,
    ) -> RuntimeApplyResult {
        if let Some(h) = pending.api_handoff.as_ref().filter(|h| !h.confirmed()) {
            let known_committed = h.has_verifier().await;
            if known_committed {
                if let Err(error) = self.confirm_runtime_api_handoff(pending).await {
                    return *error;
                }
            }
        }
        let handoff_client = if let Some(h) = pending.api_handoff.as_ref() {
            if h.confirmed() {
                match self.runtime_management_client(pending.generation).await {
                    Ok(client) => Some(client),
                    Err(_) => return RuntimeApplyResult::status("unconfirmed"),
                }
            } else {
                Some(h.origin.clone())
            }
        } else {
            None
        };
        let client = handoff_client.as_deref().unwrap_or(client);
        if pending.api_handoff.as_ref().is_none_or(|h| h.confirmed()) {
            if let Err(result) = paired_runtime_capabilities(client, &pending.pairing).await {
                return *result;
            }
        }
        let Some(identity) = pending.plan.expected.as_ref() else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        let ticket_expired_before_status =
            !runtime_plan_ticket_is_live(pending.plan.expires_at_unix_milli);
        let mut result = match client
            .get_runtime_config_status(daemon::RuntimeConfigStatusRequest {
                contract_version: 1,
                transaction_id: pending.plan.transaction_id.clone(),
                runtime_incarnation: identity.incarnation.clone(),
            })
            .await
        {
            Ok(status)
                if status.contract_version == 1
                    && status.lookup_state == daemon::RuntimeLookupState::Found as i32
                    && status.active.as_ref().is_some_and(|active| {
                        pending.pairing.incarnation.as_deref() == Some(active.incarnation.as_str())
                    }) =>
            {
                match status.operation {
                    Some(operation) => {
                        let active_matches =
                            identity_equal(status.active.as_ref(), operation.active.as_ref())
                                && status.control_revision == operation.control_revision;
                        match self
                            .acknowledge_regeneration_owner(pending, operation)
                            .await
                        {
                            Ok(operation) => {
                                let mut result = self
                                    .settle_runtime_operation_with_physical_verification(
                                        pending, operation,
                                    )
                                    .await;
                                if !active_matches {
                                    result.rejected_selection_revision = None;
                                    result.reasons.retain(|reason| {
                                        !matches!(
                                            reason.code,
                                            "ABORTING_UNAPPLIED"
                                                | "ABORTED_DEGRADED"
                                                | "TUN_RESTORATION_INCOMPLETE"
                                                | "TUN_SESSIONS_RESET"
                                        )
                                    });
                                }
                                result
                            }
                            Err(error) => *error,
                        }
                    }
                    None => RuntimeApplyResult::status("unconfirmed"),
                }
            }
            // Core drops only records that are no longer in flight, and every
            // commit advances applied_revision. Before plan expiry an unconsumed
            // plan is also UNKNOWN and Core may still admit it. Only a Status
            // requested after expiry can prove it never published.
            Ok(status)
                if status.contract_version == 1
                    && ticket_expired_before_status
                    && status.lookup_state
                        == daemon::RuntimeLookupState::UnknownOrExpired as i32
                    && identity_equal(status.active.as_ref(), Some(identity))
                    && status.control_revision == pending.plan.expected_control_revision =>
            {
                let released = self.release_unapplied_runtime_pending(pending);
                RuntimeApplyResult::status(if released { "rejected" } else { "unconfirmed" })
            }
            _ => RuntimeApplyResult::status("unconfirmed"),
        };
        result.transaction_id = Some(pending.plan.transaction_id.clone());
        result.runtime_generation = Some(pending.generation);
        result.selection_intent_generation = Some(pending.intent);
        result
    }

    /// iOS retains its established desired-profile regeneration contract. The
    /// provider acknowledges reload bytes; this original App owner separately
    /// attests durable D while excluding writers through the bounded RPC.
    async fn acknowledge_regeneration_owner(
        self: &Arc<Self>,
        pending: &PendingOperation,
        operation: daemon::RuntimeConfigOperation,
    ) -> Result<daemon::RuntimeConfigOperation, Box<RuntimeApplyResult>> {
        let unconfirmed = || Box::new(RuntimeApplyResult::status("unconfirmed"));
        if !pending.matches_receipt(&operation) {
            return Err(unconfirmed());
        }
        if matches!(
            daemon::RuntimeOperationState::try_from(operation.state),
            Ok(daemon::RuntimeOperationState::Committed
                | daemon::RuntimeOperationState::CommittedDurabilityPending)
        ) {
            if pending.committed_identity(&operation).is_none() {
                return Err(unconfirmed());
            }
            self.confirm_runtime_api_handoff(pending).await?;
        }
        if operation.persistence_mode != "app_authoritative_regeneration"
            || !operation.owner_reload_acknowledged
            || operation.durable
            || operation.state != daemon::RuntimeOperationState::CommittedDurabilityPending as i32
        {
            return Ok(operation);
        }
        let active = pending
            .committed_identity(&operation)
            .ok_or_else(unconfirmed)?
            .clone();
        let control = match self.runtime_management_client(pending.generation).await {
            Ok(control) => control,
            Err(_) => return Err(Box::new(RuntimeApplyResult::status("unconfirmed"))),
        };
        let me = Arc::clone(self);
        let pending = pending.clone();
        let transaction = operation.transaction_id.clone();
        let control_revision = operation.control_revision;
        let handle = tokio::runtime::Handle::current();
        let acknowledged = tokio::task::spawn_blocking(move || {
            let client = control;
            handle.block_on(paired_runtime_capabilities(&client, &pending.pairing))?;
            Ok(me
                .config
                .with_durable_runtime_owner(&pending.desired, |digest, revision| {
                    me.selector_reconcile
                        .try_with_intent_claim(|intent| {
                            if intent != pending.intent
                                || !me.saved_revision_matches(pending.saved_revision)
                                || me.gate.try_idle_generation() != Some(pending.generation)
                                || !me.status.try_read().is_ok_and(|status| status.running)
                            {
                                return None;
                            }
                            let response = handle
                                .block_on(client.acknowledge_runtime_persistence(
                                    daemon::RuntimePersistenceAcknowledgementRequest {
                                        contract_version: 1,
                                        transaction_id: transaction.clone(),
                                        active: Some(active.clone()),
                                        control_revision,
                                        persistence_mode: "app_authoritative_regeneration".into(),
                                        desired_state_digest: digest.clone(),
                                        desired_state_revision: revision.clone(),
                                    },
                                ))
                                .ok()?;
                            (response.transaction_id == transaction
                                && identity_equal(response.active.as_ref(), Some(&active))
                                && response.control_revision == control_revision
                                && response.persistence_mode == "app_authoritative_regeneration"
                                && response.owner_reload_acknowledged
                                && response.desired_state_digest == digest
                                && response.desired_state_revision == revision)
                                .then_some(response)
                        })
                        .flatten()
                })
                .ok()
                .flatten())
        })
        .await;
        match acknowledged {
            Ok(Ok(value)) => Ok(value.unwrap_or(operation)),
            Ok(Err(error)) => Err(error),
            Err(_) => Ok(operation),
        }
    }

    // Called only with a verified committed receipt or the exact, freshly
    // authenticated NoOp Plan. Host work is reserved before R is published.
    fn publish_prepared_runtime_candidate(
        &self,
        pending: &PendingOperation,
        transaction_id: Option<&str>,
        active: Option<daemon::RuntimeIdentity>,
        control_revision: u64,
        confirmation: Option<&str>,
        verified_proxy_preview: Option<&str>,
    ) -> Result<(bool, Option<u64>, Option<host_effects::HostEffectExecution>), RuntimeClaimError>
    {
        let mut committed_tailnet_token = None;
        let mut tailnet_context_changed = false;
        let mut host_execution = None;
        let mut tailnet_notice_revoked = false;
        let saved_digest = super::prerequisite::digest(&pending.candidate).ok();
        let publish = || {
            if !self.protected_runtime_publication_current(pending) {
                return false;
            }
            // Native exit-status readers acquire observations, selector and R in this order.
            let mut native_observation = self
                .native_observation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Ok(mut snapshot) = self.switch_snapshot.write() else {
                return false;
            };
            let Ok(mut current) = self.current_config.write() else {
                return false;
            };
            let Ok(mut startup) = self.startup_snapshot.write() else {
                return false;
            };
            let ready = self.ready_main.read().ok().and_then(|ready| ready.clone());
            let Ok(mut baseline) = self.runtime_config_baseline.write() else {
                return false;
            };
            let Some(previous) = baseline.as_ref().filter(|baseline| {
                baseline.generation == pending.generation && baseline.pairing == pending.pairing
            }) else {
                return false;
            };
            let Ok(mut binding_state) = self.runtime_binding_state.lock() else {
                return false;
            };
            let running = current.as_ref().cloned().unwrap_or(Value::Null);
            if transaction_id.is_none() {
                let Ok(mut state) = self.runtime_config_apply.lock() else {
                    return false;
                };
                if !state.host_only_preserves_pending_core(pending)
                    || state.host.has_in_flight()
                    || confirmation.is_some_and(|token| {
                        !state.impact.as_ref().is_some_and(|choice| {
                            choice.token == token
                                && choice.running == running
                                && self.config.saved_revision() == choice.saved_revision
                                && choice.pending.plan.plan_id == pending.plan.plan_id
                                && choice.pending.plan.impact_digest == pending.plan.impact_digest
                        })
                    })
                {
                    return false;
                }
                if !runtime_plan_ticket_is_live(pending.plan.expires_at_unix_milli) {
                    return false;
                }
                // An authenticated NoOp can accept a new rule-file stamp
                // without changing the graph or invalidating an open listener preview.
                let keep_listener_choice = confirmation.is_none()
                    && pending.candidate == running
                    && state.impact.as_ref().is_some_and(|choice| {
                        choice.only_changes_proxy_listener_ports()
                            && choice.running == running
                            && choice.pending.desired == pending.desired
                            && choice.saved_revision == self.config.saved_revision()
                            && choice.pending.generation == pending.generation
                            && choice.pending.intent == pending.intent
                            && identity_equal(
                                choice.pending.plan.expected.as_ref(),
                                active.as_ref(),
                            )
                            && choice.pending.plan.expected_control_revision == control_revision
                            && pending
                                .host_plan
                                .as_ref()
                                .zip(choice.pending.host_plan.as_ref())
                                .is_some_and(|(now, preview)| {
                                    now.effects.is_empty()
                                        && now.host_epoch == preview.host_epoch
                                        && if preview.effects.is_empty() {
                                            now.physical_facts_digest
                                                == preview.physical_facts_digest
                                        } else {
                                            verified_proxy_preview == Some(choice.token.as_str())
                                        }
                                })
                    });
                if !keep_listener_choice {
                    state.impact = None;
                }
                state.restart = None;
            }
            if let Some(plan) = pending
                .host_plan
                .as_ref()
                .filter(|plan| !plan.effects.is_empty())
            {
                let execution = host_effects::HostEffectExecution {
                    execution_id: uuid::Uuid::new_v4().to_string(),
                    transaction_id: transaction_id.map(str::to_owned),
                    generation: pending.generation,
                    intent: pending.intent,
                    #[cfg(desktop)]
                    saved_revision: pending
                        .saved_revision
                        .filter(|_| pending.candidate == pending.desired),
                    plan: plan.clone(),
                    desired: pending.candidate.clone(),
                    core_active: active.clone(),
                    core_control_revision: control_revision,
                };
                if !self.begin_runtime_host_execution(execution.clone(), &running) {
                    return false;
                }
                host_execution = Some(execution);
            }
            let next_snapshot =
                Self::build_switch_snapshot(&pending.typed, &pending.generated, &pending.deps);
            let exit_mapping_changed = snapshot
                .as_ref()
                .is_none_or(|previous| previous.id_to_tag != next_snapshot.id_to_tag)
                || super::native_auto::blocked_runtime_exit(&running)
                    != super::native_auto::blocked_runtime_exit(&pending.candidate);
            self.coex
                .commit_config(&mut current, pending.candidate.clone());
            *snapshot = Some(next_snapshot);
            *startup = Some(pending.candidate.clone());
            let protected_physical_root = (|| {
                let owner = previous.protected_physical_root.as_ref()?;
                if protected_generated_policy_compatible(&previous.generated, &pending.generated) {
                    Some(Arc::clone(owner))
                } else {
                    // Core may replace TUN normally; the previous physical source
                    // cannot attest the replacement's new kernel birth/policy.
                    owner.revoke();
                    None
                }
            })();
            let api_saved_projection = active.as_ref().and_then(|active| {
                api_handoff::ApiSavedProjection::after_graph_commit(
                    previous,
                    ready.as_ref()?,
                    pending,
                    saved_digest.clone()?,
                    active,
                )
            });
            if previous.observed_active != active {
                tailnet_notice_revoked = self.clear_tailnet_reconnect();
            }
            if transaction_id.is_some() && exit_mapping_changed {
                native_observation.expire_graph_frame();
            }
            drop(native_observation);
            let previous_rules = PathBuf::from(&previous.deps.runtime_rules_dir);
            let previous_paths = Arc::clone(&previous.rule_resource_paths);
            let rule_paths = rule_resource_paths(&pending.typed, &pending.deps);
            *baseline = Some(RuntimeConfigBaseline {
                management: previous.management.clone(),
                control: previous.control.clone(),
                api_epoch: previous.api_epoch.clone(),
                dashboard_enabled: previous.dashboard_enabled,
                api_saved_projection,
                api_handed_off: previous.api_handed_off,
                api_log_handoff: previous.api_log_handoff.clone(),
                generation: pending.generation,
                committed_transaction: transaction_id
                    .map(str::to_owned)
                    .or_else(|| previous.committed_transaction.clone()),
                observed_active: active.clone(),
                pool_observed_revision: if active
                    .as_ref()
                    .zip(previous.observed_active.as_ref())
                    .is_some_and(|(next, old)| {
                        next.incarnation == old.incarnation
                            && next.effective_digest == old.effective_digest
                    }) {
                    previous.pool_observed_revision
                } else {
                    0
                },
                observed_control_revision: control_revision,
                pairing: pending.pairing.clone(),
                physical_route_config: pending.physical_route_config.clone(),
                protected_physical_root,
                deps: pending.deps.clone(),
                rule_resource_paths: Arc::clone(&rule_paths),
                rejected_rule_sources: Arc::clone(&pending.rejected_rule_sources),
                diagnostic_secret_keys: RuntimeConfigBaseline::diagnostic_keys(&pending.typed),
                generated: pending.generated.clone(),
                android_mesh_id: previous.android_mesh_id.clone(),
            });
            // Android tailnet activation reads the accepted baseline's rule paths.
            // Keep the generation publication fence, but release its baseline writer.
            drop(baseline);
            self.retain_builtin_rule_repairs(|tag| {
                find_builtin(tag).is_none_or(|builtin| {
                    !previous_paths.contains(&previous_rules.join(&builtin.file_name))
                        || rule_paths.contains(
                            &Path::new(&pending.deps.runtime_rules_dir).join(builtin.file_name),
                        )
                })
            });
            if let Ok(mut status) = self.status.write() {
                status.mixed_port = pending
                    .generated
                    .inbounds
                    .iter()
                    .find(|inbound| {
                        inbound.tag == MIXED_INBOUND_TAG && inbound.type_field == "mixed"
                    })
                    .and_then(|inbound| inbound.listen_port)
                    .unwrap_or(0);
            }
            binding_state.plan = pending.binding_plan.clone();
            binding_state.explicit_unavailable = Default::default();
            tailnet_context_changed =
                self.activate_tailnet_context(pending.generation, pending.tailnet_bindings.clone());
            #[cfg(any(target_os = "android", target_os = "ios"))]
            self.retain_mobile_tailnet_routes(
                pending.generation,
                &pending.typed,
                &pending.generated,
            );
            committed_tailnet_token = self.tailnet_context().map(|context| context.token);
            true
        };
        let published = self.with_runtime_candidate_claim(
            pending.saved_revision.is_some() || confirmation.is_some(),
            pending.generation,
            pending.intent,
            publish,
        )?;
        if !published {
            return Err(RuntimeClaimError::Rejected);
        }
        if tailnet_notice_revoked {
            super::tailnet_rules::notify_tailnet_reconnect_changed();
        }
        Ok((
            tailnet_context_changed,
            committed_tailnet_token,
            host_execution,
        ))
    }

    async fn settle_runtime_operation_with_physical_verification(
        self: &Arc<Self>,
        pending: &PendingOperation,
        operation: daemon::RuntimeConfigOperation,
    ) -> RuntimeApplyResult {
        let committed = operation.state == daemon::RuntimeOperationState::Committed as i32
            || operation.state == daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
        if !pending.published
            && committed
            && operation.contract_version == 1
            && operation.transaction_id == pending.plan.transaction_id
            && operation.candidate_digest == pending.plan.candidate_digest
            && operation.impact_digest == pending.plan.impact_digest
            && pending.protected_binding_plan.is_some()
            && !self.verify_prepared_physical_bindings(pending).await
        {
            if let Some(owner) = pending.protected_physical_root.as_ref() {
                owner.revoke();
            }
        }
        // The original settlement records the verified Core fact even when
        // current physical facts no longer permit App R publication.
        Box::pin(self.settle_runtime_operation(pending, operation)).await
    }

    fn committed_runtime_without_publication(
        &self,
        pending: &PendingOperation,
        operation: &daemon::RuntimeConfigOperation,
        reason: &'static str,
    ) -> RuntimeApplyResult {
        if self.gate.generation() == pending.generation {
            if let Ok(mut snapshot) = self.switch_snapshot.write() {
                *snapshot = None;
            }
            self.selector_reconcile.mark_required();
        }
        let mut result = RuntimeApplyResult::status("unconfirmed");
        result.core_state = Some("committed");
        result.configuration_durable = Some(operation.durable);
        result.persistence_mode = Some(operation.persistence_mode.clone());
        result.retirement_state = Some(operation.retirement_state.clone());
        result.transaction_id = Some(pending.plan.transaction_id.clone());
        result.runtime_generation = Some(pending.generation);
        result.selection_intent_generation = Some(pending.intent);
        result.reasons.push(RuntimeApplyReason {
            code: reason,
            path: "runtime.publication".into(),
        });
        self.annotate_runtime_native_result(&mut result);
        result
    }

    /// Shared by a verified unapplied receipt and a proven-unapplied expired one.
    fn release_unapplied_runtime_pending(&self, pending: &PendingOperation) -> bool {
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != pending.generation {
            return false;
        }
        let Ok(mut state) = self.runtime_config_apply.lock() else {
            return false;
        };
        let Some(owner) = state.pending.take_if(|owner| {
            !owner.published
                && owner.generation == pending.generation
                && owner.intent == pending.intent
                && owner.plan.transaction_id == pending.plan.transaction_id
                && owner.plan.plan_id == pending.plan.plan_id
        }) else {
            return false;
        };
        drop(state);
        // A verified unapplied receipt withdraws this transaction's armed
        // reservation; a pre-RPC release finds it unarmed and changes nothing.
        self.settle_tailscale_claim(&owner, Settle::Unapplied);
        #[cfg(target_os = "android")]
        if let Some(writer) = owner.android_runtime_writer.as_ref() {
            for source in &writer.staged_sources {
                source.remove_unapplied();
            }
        }
        if let Some(h) = owner.api_handoff.as_ref() {
            h.revoke();
        }
        if let Some(token) = owner.tailnet_suspended_token {
            self.resume_tailnet_context(owner.generation, token);
        }
        #[cfg(target_os = "ios")]
        self.resume_ios_tailnet_writer(owner.generation);
        true
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub(super) fn mobile_tailnet_core_apply_pending(&self) -> bool {
        self.runtime_config_apply.lock().map_or(true, |state| {
            state
                .pending
                .as_ref()
                .is_some_and(|pending| !pending.published)
        })
    }

    fn canary_observation_unchanged(&self, pending: &PendingOperation) -> bool {
        if pending.network_canary.is_none() {
            return self.network_canary.observes(None);
        }
        let Ok(baseline) = self.runtime_config_baseline.read() else {
            return false;
        };
        baseline.as_ref().is_some_and(|previous| {
            previous.generation == pending.generation
                && identity_equal(
                    previous.observed_active.as_ref(),
                    pending.plan.expected.as_ref(),
                )
                && self
                    .network_canary
                    .observes(pending.network_canary.as_ref())
        })
    }

    fn rearm_published_network_canary(self: &Arc<Self>, pending: &PendingOperation) {
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() == pending.generation {
            self.arm_network_canary(pending.generation, pending.network_canary.clone());
        }
    }

    async fn settle_runtime_operation(
        self: &Arc<Self>,
        pending: &PendingOperation,
        operation: daemon::RuntimeConfigOperation,
    ) -> RuntimeApplyResult {
        if !pending.matches_receipt(&operation) {
            return RuntimeApplyResult::status("unconfirmed");
        }
        let committed = operation.state == daemon::RuntimeOperationState::Committed as i32
            || operation.state == daemon::RuntimeOperationState::CommittedDurabilityPending as i32;
        if !committed {
            if matches!(
                daemon::RuntimeOperationState::try_from(operation.state),
                Ok(daemon::RuntimeOperationState::RejectedUnapplied
                    | daemon::RuntimeOperationState::AbortedUnapplied)
            ) {
                if !identity_equal(operation.active.as_ref(), operation.before.as_ref())
                    || operation.control_revision != pending.plan.expected_control_revision
                    || !self.release_unapplied_runtime_pending(pending)
                {
                    return RuntimeApplyResult::status("unconfirmed");
                }
                if let Some(plan) = &pending.left_mesh_direct {
                    let _write = SELECTOR_WRITE_FENCE.begin().await;
                    if !self.restore_mesh_direct(plan, pending.generation).await {
                        return self.restart_choice_at_revision(
                            &pending.candidate,
                            "structuralChange",
                            vec!["runtime.clash_mode".into()],
                            pending.generation,
                            pending.intent,
                            pending.saved_revision,
                        );
                    }
                }
                #[cfg(any(target_os = "android", target_os = "ios"))]
                self.schedule_mobile_tailnet_routes(pending.generation);
                let mut result = RuntimeApplyResult::status("rejected");
                #[cfg(target_os = "android")]
                if let Some(admission) = pending.android_runtime_writer.as_ref() {
                    use super::android_bridge::tailscale_store;
                    if operation.state == daemon::RuntimeOperationState::AbortedUnapplied as i32
                        && !admission.endpoints.is_empty()
                    {
                        let committed = self.android_main_token.lock().ok().and_then(|slot| {
                            let owner = slot.as_ref().filter(|owner| admission.owns(owner))?;
                            Some(
                                owner
                                    .runtime_tailscale
                                    .as_ref()
                                    .map(|history| history.writers.clone())
                                    .unwrap_or_default(),
                            )
                        });
                        if let (Some(before), Some(committed)) =
                            (operation.before.as_ref(), committed)
                        {
                            if tailscale_store::acknowledge_aborted_runtime_main(
                                &admission.original,
                                &before.incarnation,
                                &pending.plan.candidate_digest,
                                &committed,
                            )
                            .await
                            .is_err()
                            {
                                log::warn!("Android Tailscale abort acknowledgement unavailable");
                            }
                        }
                    }
                    let rebuild = if admission.core_writer_limit(&operation.errors) {
                        Some(ANDROID_TAILSCALE_WRITER_LIMIT)
                    } else {
                        match operation.before.as_ref() {
                            Some(before)
                                if tailscale_store::check_runtime_main_admission(
                                    &admission.target,
                                    &admission.original,
                                    &before.incarnation,
                                    None,
                                )
                                .await
                                    == Ok(tailscale_store::RuntimeMainAdmission::Quarantined) =>
                            {
                                Some(ANDROID_TAILSCALE_QUARANTINED)
                            }
                            _ => None,
                        }
                    };
                    if let Some(code) = rebuild {
                        if pending.saved_revision.is_some() {
                            return self.restart_choice_at_revision(
                                &pending.candidate,
                                code,
                                vec!["endpoints.tailscale".into()],
                                pending.generation,
                                pending.intent,
                                pending.saved_revision,
                            );
                        }
                        result.reasons.push(RuntimeApplyReason {
                            code,
                            path: "endpoints.tailscale".into(),
                        });
                    }
                }
                if operation.state == daemon::RuntimeOperationState::RejectedUnapplied as i32
                    && operation
                        .errors
                        .iter()
                        .any(|error| error.code == PLAN_PRECONDITION_CHANGED)
                {
                    result.reasons.push(RuntimeApplyReason {
                        code: PLAN_PRECONDITION_CHANGED,
                        path: "runtime.apply".into(),
                    });
                }
                result.reasons.extend(
                    [
                        "PREPARATION_FAILED",
                        "PREPARATION_PANIC",
                        "PREPARATION_DEADLINE_EXCEEDED",
                        "PREPARATION_CANCELED",
                    ]
                    .into_iter()
                    .filter(|code| operation.errors.iter().any(|error| error.code == *code))
                    .map(|code| RuntimeApplyReason {
                        code,
                        path: "runtime.prepare".into(),
                    }),
                );
                if operation.state == daemon::RuntimeOperationState::AbortedUnapplied as i32 {
                    result.record_tun_rollback(&operation.errors);
                }
                if matches!(
                    pending.rejection_feedback,
                    RuntimeApplyRejectionFeedback::SelectedExit(_)
                ) {
                    result.rejected_selection_revision = pending.saved_revision;
                }
                return result;
            }
            let mut result = RuntimeApplyResult::status("unconfirmed");
            if identity_equal(operation.active.as_ref(), operation.before.as_ref())
                && operation.control_revision == pending.plan.expected_control_revision
            {
                if let Ok(
                    state @ (daemon::RuntimeOperationState::AbortingUnapplied
                    | daemon::RuntimeOperationState::AbortedDegraded),
                ) = daemon::RuntimeOperationState::try_from(operation.state)
                {
                    result.reasons.push(RuntimeApplyReason {
                        code: state.as_str_name(),
                        path: "runtime.apply".into(),
                    });
                    result.record_tun_rollback(&operation.errors);
                }
            }
            return result;
        }
        if pending.committed_identity(&operation).is_none() {
            return RuntimeApplyResult::status("unconfirmed");
        }
        // The kernel committed this exact transaction whatever App publication
        // decides next; its removals start retiring now.
        #[cfg(not(target_os = "android"))]
        self.settle_tailscale_claim(pending, Settle::Committed);
        let retirement = operation.retirement_state.as_str();
        #[cfg(target_os = "android")]
        let retirement = if let Some(admission) = pending.android_runtime_writer.as_ref() {
            if self
                .acknowledge_android_tailscale_retirement(&admission.retiring, retirement)
                .await
            {
                retirement
            } else {
                "UNKNOWN"
            }
        } else {
            retirement
        };
        self.observe_tailscale_retirement(pending.tailscale_claim.as_ref(), retirement);
        if pending.api_handoff.as_ref().is_some_and(|h| !h.confirmed()) {
            return RuntimeApplyResult::status("unconfirmed");
        }
        // Record the verified Core fact even when a later App owner prevents R
        // publication. This does not grant the old intent any new rights.
        let mut observe_retirement = false;
        let native_owner_retained;
        {
            let superseded = self.regeneration_owner_superseded(pending, &operation);
            let _publication = self.gate.lock_generation_publication();
            if let Ok(mut state) = self.runtime_config_apply.lock() {
                // The exact receipt remains a native fact after a lifecycle
                // gate bump, while publication and current K retain their CAS.
                let owner_retained = (self.gate.generation() == pending.generation
                    && self.core_running())
                    || state.pending.as_ref().is_some_and(|original| {
                        original.generation == pending.generation
                            && original.intent == pending.intent
                            && original.plan.transaction_id == pending.plan.transaction_id
                    })
                    || state
                        .native_retirements
                        .get(&operation.transaction_id)
                        .is_some_and(|original| {
                            original.receipt.generation == pending.generation
                                && original.receipt.intent == pending.intent
                        });
                native_owner_retained = owner_retained;
                if owner_retained {
                    observe_retirement = state.observe_native_retirement(pending, &operation);
                }
                if owner_retained && self.gate.generation() == pending.generation {
                    state.kernel = Some(RuntimeKernelReceipt {
                        generation: pending.generation,
                        intent: pending.intent,
                        publication: if superseded {
                            RuntimeReceiptPublication::RegenerationSuperseded
                        } else {
                            RuntimeReceiptPublication::Current
                        },
                        operation: operation.clone(),
                    });
                }
            } else {
                native_owner_retained = false;
            }
        }
        if !native_owner_retained && self.gate.generation() != pending.generation {
            // Real stop-success cleared custody. A late old callback cannot
            // recreate native debt after that terminal ownership boundary.
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        }
        if observe_retirement {
            self.spawn_runtime_retirement_reconcile(pending, &operation);
        }
        #[cfg(target_os = "android")]
        if !pending.published {
            if let Err(reason) = self
                .bind_committed_android_runtime_writer(pending, &operation)
                .await
            {
                return self.committed_runtime_without_publication(pending, &operation, reason);
            }
        }
        let still_current = || {
            self.selector_operation_is_current(pending.generation, pending.intent)
                && self.saved_revision_matches(pending.saved_revision)
        };
        let was_current = still_current();
        // The runtime writer holds switch_serial through this snapshot and
        // the successful publication below. Lifecycle changes still fence on generation.
        let rearm_canary =
            was_current && !pending.published && !self.canary_observation_unchanged(pending);
        let publication = if !was_current {
            None
        } else if pending.published {
            Some((false, None, None))
        } else if !self.protected_runtime_publication_current(pending) {
            return self.committed_runtime_without_publication(
                pending,
                &operation,
                "PHYSICAL_ROUTE_FACTS_CHANGED",
            );
        } else {
            self.publish_committed_runtime_candidate(pending, &operation)
                .await
        };
        // A supersession while waiting can prevent publication. Once the
        // claim committed R, finish its bookkeeping and any host execution.
        if !was_current || (publication.is_none() && !still_current()) {
            // A terminal receipt must not publish over a newer owner. Preserve
            // nondurable generic debt; only verified regeneration supersession
            // permits a corrective latest-D transaction. Invalidate stale cheap
            // selector classification until a fresh graph transaction reconciles.
            let superseded = self.regeneration_owner_superseded(pending, &operation);
            // A committed graph with generic persistence failure remains owned
            // pending debt even after selection intent changes. Only an actually
            // durable receipt or verified regeneration supersession releases it.
            let releases_pending = stale_receipt_releases_pending(&operation, superseded);
            let publication = if superseded {
                RuntimeReceiptPublication::RegenerationSuperseded
            } else if pending.saved_revision.is_some() && releases_pending {
                RuntimeReceiptPublication::StagedSaveSuperseded
            } else {
                RuntimeReceiptPublication::Current
            };
            if releases_pending {
                if let Ok(mut state) = self.runtime_config_apply.lock() {
                    state.pending = None;
                    if pending.saved_revision.is_some()
                        && publication != RuntimeReceiptPublication::Current
                    {
                        if let Some(kernel) = state.kernel.as_mut().filter(|kernel| {
                            kernel.generation == pending.generation
                                && kernel.intent == pending.intent
                                && kernel.operation.transaction_id == operation.transaction_id
                        }) {
                            kernel.publication = publication;
                        }
                        if let Some(native) = state
                            .native_retirements
                            .get_mut(&operation.transaction_id)
                            .filter(|native| {
                                native.receipt.generation == pending.generation
                                    && native.receipt.intent == pending.intent
                            })
                        {
                            native.receipt.publication = publication;
                        }
                    }
                }
            }
            if self.gate.generation() == pending.generation {
                if let Ok(mut snapshot) = self.switch_snapshot.write() {
                    *snapshot = None;
                }
                self.selector_reconcile.mark_required();
            }
            let mut result = RuntimeKernelReceipt {
                generation: pending.generation,
                intent: pending.intent,
                publication,
                operation: operation.clone(),
            }
            .result();
            result.status = "conflict";
            result.ok = false;
            result.pending_apply = true;
            self.annotate_runtime_native_result(&mut result);
            if let Some(owner) = pending.staged_save_owner().filter(|_| !releases_pending) {
                self.retain_staged_save_recovery_receipt(owner, &mut result);
            }
            return result;
        }
        let Some((tailnet_context_changed, committed_tailnet_token, host_execution)) = publication
        else {
            return self.committed_runtime_without_publication(
                pending,
                &operation,
                "RUNTIME_PUBLICATION_UNCONFIRMED",
            );
        };
        if let Some(execution) = host_execution {
            self.spawn_runtime_host_effects(execution);
        }
        if !pending.published {
            if tailnet_context_changed {
                self.restart_tailnet_relay_if_active(pending.generation);
            }
            #[cfg(any(target_os = "android", target_os = "ios"))]
            self.schedule_mobile_tailnet_routes(pending.generation);
            if rearm_canary {
                self.rearm_published_network_canary(pending);
            }
            let mut evidence = pending.mesh_evidence.clone();
            evidence.tailnet_token = committed_tailnet_token;
            self.publish_mesh_route_runtime_receipt(evidence);
            if operation.retirement_state == "DRAINED" {
                self.spawn_runtime_retirement_reconcile(pending, &operation);
            }
        }
        // The provider accepted reload bytes, but a newer durably saved D is
        // authoritative for the next App bootstrap. Keep the old kernel receipt
        // nondurable; expose explicit supersession and allow a corrective latest-D
        // transaction instead of falsely acknowledging the obsolete version.
        if self.regeneration_owner_superseded(pending, &operation) {
            if let Ok(mut state) = self.runtime_config_apply.lock() {
                state.pending = None;
                if let Some(kernel) = state.kernel.as_mut() {
                    kernel.publication = RuntimeReceiptPublication::RegenerationSuperseded;
                }
            }
            let mut result = RuntimeKernelReceipt {
                generation: pending.generation,
                intent: pending.intent,
                publication: RuntimeReceiptPublication::RegenerationSuperseded,
                operation: operation.clone(),
            }
            .result();
            self.annotate_runtime_native_result(&mut result);
            return result;
        }
        if let Ok(mut state) = self.runtime_config_apply.lock() {
            state.pending = if operation.durable
                && operation.state == daemon::RuntimeOperationState::Committed as i32
            {
                None
            } else {
                let mut retained = pending.clone();
                retained.published = true;
                Some(retained)
            };
        }
        #[cfg(target_os = "ios")]
        if operation.durable && operation.state == daemon::RuntimeOperationState::Committed as i32 {
            self.rebind_ios_tailnet_writer(pending.generation).await;
        }
        self.restart_deferred.store(false, Ordering::SeqCst);
        let mut result = RuntimeApplyResult::status(
            if operation.durable
                && operation.state == daemon::RuntimeOperationState::Committed as i32
            {
                "hotApplied"
            } else {
                "hotDurabilityPending"
            },
        );
        result.persistence_mode = Some(operation.persistence_mode);
        result.core_state = Some("committed");
        result.configuration_durable = Some(
            operation.durable && operation.state == daemon::RuntimeOperationState::Committed as i32,
        );
        result.retirement_state = Some(operation.retirement_state);
        self.annotate_runtime_native_result(&mut result);
        result
    }

    async fn publish_committed_runtime_candidate(
        &self,
        pending: &PendingOperation,
        operation: &daemon::RuntimeConfigOperation,
    ) -> Option<(bool, Option<u64>, Option<host_effects::HostEffectExecution>)> {
        let publish = || {
            self.publish_prepared_runtime_candidate(
                pending,
                Some(&pending.plan.transaction_id),
                operation.active.clone(),
                operation.control_revision,
                None,
                None,
            )
        };
        let Some(owner) = pending.staged_save_owner() else {
            return publish().ok();
        };
        // A verified receipt already consumed the Plan. Only local publication
        // may retry here, even if the original Plan ticket has since expired.
        self.try_runtime_saved_commit(Some(owner), None, |desired| {
            if desired != &pending.desired || !self.saved_revision_matches(Some(owner.revision)) {
                return Err(RuntimeClaimError::Rejected);
            }
            publish()
        })
        .await
    }

    async fn execute_runtime_host_only(
        self: &Arc<Self>,
        client: &SingBoxApiClient,
        pending: PendingOperation,
        confirmation: Option<&str>,
    ) -> RuntimeApplyResult {
        let runtime = Arc::clone(self);
        let desired = pending.desired.clone();
        let durable = tokio::task::spawn_blocking(move || {
            runtime
                .config
                .with_durable_runtime_owner(&desired, |_, _| ())
                .is_ok()
        })
        .await
        .unwrap_or(false);
        if !durable {
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        }
        let capabilities = match paired_runtime_capabilities(client, &pending.pairing).await {
            Ok(capabilities) => capabilities,
            Err(result) => return self.remember_runtime_result(*result),
        };
        let baseline_matches = self.runtime_config_baseline.read().is_ok_and(|baseline| {
            baseline.as_ref().is_some_and(|baseline| {
                baseline.generation == pending.generation
                    && baseline.pairing == pending.pairing
                    && self.status.read().is_ok_and(|status| {
                        status.mixed_port
                            == baseline
                                .generated
                                .inbounds
                                .iter()
                                .find(|inbound| {
                                    inbound.tag == MIXED_INBOUND_TAG
                                        && inbound.type_field == "mixed"
                                })
                                .and_then(|inbound| inbound.listen_port)
                                .unwrap_or(0)
                    })
            })
        });
        if !pending.plan.no_op
            || pending.api_handoff.is_some()
            || !baseline_matches
            || !capabilities.connected_hot_enabled
            || !identity_equal(capabilities.active.as_ref(), pending.plan.expected.as_ref())
            || capabilities.control_revision != pending.plan.expected_control_revision
            || pending
                .plan
                .expected
                .as_ref()
                .is_none_or(|identity| identity.effective_digest != pending.plan.candidate_digest)
            || pending.host_plan.as_ref().is_none_or(|plan| {
                plan.strategy != host_effects::HostEffectStrategy::HostOnly
                    || !self.runtime_host_facts_match(plan)
            })
        {
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        }
        // No ApplyRuntimeConfig and no invented RuntimeConfigOperation: this is
        // the already active graph observed by the original NoOp Plan and CAS.
        if !self.verify_prepared_physical_bindings(&pending).await {
            let mut result = RuntimeApplyResult::status("unconfirmed");
            result.core_state = Some("unchanged");
            return self.remember_runtime_result(result);
        }
        let rearm_canary = !self.canary_observation_unchanged(&pending);
        #[cfg(target_os = "ios")]
        if !self
            .pause_ios_tailnet_writer(
                pending.generation,
                Some((&pending.generated, &pending.typed)),
                None,
            )
            .await
        {
            return self.remember_runtime_result(RuntimeApplyResult::status("unconfirmed"));
        }
        // A rule NoOp captures no host effect. Recheck a retained proxy
        // preview's separate physical snapshot before taking publication locks.
        let verified_proxy_preview = if confirmation.is_none() {
            self.runtime_config_apply
                .lock()
                .ok()
                .and_then(|state| {
                    let choice = state.impact.as_ref()?;
                    let plan = choice.pending.host_plan.as_ref()?;
                    (!plan.effects.is_empty()
                        && pending.candidate == choice.running
                        && choice.only_changes_proxy_listener_ports())
                    .then(|| (choice.token.clone(), plan.clone()))
                })
                .and_then(|(token, plan)| self.runtime_host_facts_match(&plan).then_some(token))
        } else {
            None
        };
        let publication = self
            .try_runtime_saved_commit(
                pending
                    .staged_save_owner()
                    .filter(|owner| self.is_automatic_edit_owner(*owner)),
                Some(pending.plan.expires_at_unix_milli),
                |desired| {
                    if desired != &pending.desired
                        || !self.saved_revision_matches(pending.saved_revision)
                    {
                        return Err(RuntimeClaimError::Rejected);
                    }
                    self.publish_prepared_runtime_candidate(
                        &pending,
                        None,
                        capabilities.active.clone(),
                        capabilities.control_revision,
                        confirmation,
                        verified_proxy_preview.as_deref(),
                    )
                },
            )
            .await;
        let Some((tailnet_changed, tailnet_token, execution)) = publication else {
            #[cfg(target_os = "ios")]
            self.rebind_ios_tailnet_writer(pending.generation).await;
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        };
        if tailnet_changed {
            self.restart_tailnet_relay_if_active(pending.generation);
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        self.schedule_mobile_tailnet_routes(pending.generation);
        #[cfg(target_os = "ios")]
        self.rebind_ios_tailnet_writer(pending.generation).await;
        let mut evidence = pending.mesh_evidence.clone();
        evidence.tailnet_token = tailnet_token;
        self.publish_mesh_route_runtime_receipt(evidence);
        if let Some(execution) = execution {
            self.spawn_runtime_host_effects(execution);
        }
        if rearm_canary {
            self.rearm_published_network_canary(&pending);
        }
        let mut result = RuntimeApplyResult::status("hotApplied");
        result.core_state = Some("unchanged");
        result.configuration_durable = Some(true);
        result.runtime_generation = Some(pending.generation);
        result.selection_intent_generation = Some(pending.intent);
        // The private Plan transaction stays unused; IPC identifies host work
        // solely by its execution id. No Core persistence callback is fabricated.
        self.remember_runtime_result(result)
    }

    fn regeneration_owner_superseded(
        &self,
        pending: &PendingOperation,
        operation: &daemon::RuntimeConfigOperation,
    ) -> bool {
        if operation.durable
            || !operation.owner_reload_acknowledged
            || operation.persistence_mode != "app_authoritative_regeneration"
        {
            return false;
        }
        let newer = self.config.current().ok().filter(|desired| {
            desired != &pending.desired || !self.saved_revision_matches(pending.saved_revision)
        });
        newer.as_ref().is_some_and(|desired| {
            self.config
                .with_durable_runtime_owner(desired, |_, _| ())
                .is_ok()
        })
    }

    /// Fresh observation is bound to the original native owner, independent of
    /// state.pending's (possibly newer) durable-D transaction and current intent.
    async fn refresh_runtime_native_retirement(
        self: &Arc<Self>,
        original: NativeRetirementObservation,
    ) -> RuntimeApplyResult {
        let generation = original.receipt.generation;
        if !self.core_running() {
            return RuntimeApplyResult::status("unconfirmed");
        }
        let Ok(client) = self.runtime_management_client(generation).await else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        if let Err(error) = paired_runtime_capabilities(&client, &original.pairing).await {
            return *error;
        }
        if listener_retirement_failed(&original.receipt.operation)
            || original.receipt.operation.retirement_state == "DRAINED"
        {
            // No repeated native cleanup or mutable status can discharge firstproof.
            return self
                .runtime_config_apply
                .lock()
                .ok()
                .and_then(|state| {
                    state
                        .native_retirements
                        .get(&original.receipt.operation.transaction_id)
                        .filter(|registered| {
                            registered.receipt.generation == generation
                                && registered.receipt.intent == original.receipt.intent
                                && registered.pairing == original.pairing
                        })
                        .map(|registered| registered.receipt.result())
                })
                .unwrap_or_else(|| RuntimeApplyResult::status("conflict"));
        }
        let Some(expected) = original.receipt.operation.before.as_ref() else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        let status = match client
            .get_runtime_config_status(daemon::RuntimeConfigStatusRequest {
                contract_version: 1,
                transaction_id: original.receipt.operation.transaction_id.clone(),
                runtime_incarnation: expected.incarnation.clone(),
            })
            .await
        {
            Ok(status) => status,
            Err(_) => return RuntimeApplyResult::status("unconfirmed"),
        };
        let result = {
            let _publication = self.gate.lock_generation_publication();
            self.runtime_config_apply
                .lock()
                .ok()
                .and_then(|mut state| state.refresh_native_retirement(&original, &status))
        };
        self.push_pending_changes();
        result.unwrap_or_else(|| RuntimeApplyResult::status("unconfirmed"))
    }

    /// Deferred node-state deletion waits for the kernel's old graph retirement,
    /// independently of durable config success. Never infer DRAINED from COMMITTED.
    fn spawn_runtime_retirement_reconcile(
        self: &Arc<Self>,
        pending: &PendingOperation,
        operation: &daemon::RuntimeConfigOperation,
    ) {
        let me = Arc::clone(self);
        let generation = pending.generation;
        let pairing = pending.pairing.clone();
        let transaction_id = pending.plan.transaction_id.clone();
        let Some(expected) = pending.plan.expected.clone() else {
            return;
        };
        let candidate_digest = pending.plan.candidate_digest.clone();
        let initial = operation.retirement_state.clone();
        let candidate = pending.candidate.clone();
        let scope = pending.deletion_scope.clone();
        let tailscale_claim = pending.tailscale_claim.clone();
        #[cfg(target_os = "android")]
        let retiring = pending
            .android_runtime_writer
            .as_ref()
            .map(|writer| writer.retiring.clone())
            .unwrap_or_default();
        // An empty deletion scope does not end native listener observation.
        // PENDING can acquire the first fixed UNKNOWN proof after K/D settle.
        tokio::spawn(async move {
            let _watch = RetirementWatch(Arc::clone(&me), tailscale_claim.clone());
            let mut retirement = initial;
            loop {
                let retained = me.runtime_config_apply.lock().is_ok_and(|state| {
                    state
                        .native_retirements
                        .get(&transaction_id)
                        .is_some_and(|original| {
                            original.receipt.generation == generation && original.pairing == pairing
                        })
                });
                if !retained && retirement != "DRAINED" {
                    return;
                }
                if retirement == "DRAINED" {
                    if scope.is_empty() {
                        return;
                    }
                    let _serial = me.switch_serial.lock().await;
                    if me.verify_cached_runtime_pairing(generation).await.is_err() {
                        return;
                    }
                    if me.gate.generation() == generation
                        && me.core_running()
                        && me.current_config_snapshot().as_ref() == Some(&candidate)
                        && me
                            .runtime_config_baseline
                            .read()
                            .ok()
                            .and_then(|baseline| {
                                baseline
                                    .as_ref()
                                    .filter(|baseline| baseline.pairing == pairing)
                                    .and_then(|baseline| baseline.committed_transaction.clone())
                            })
                            .as_deref()
                            == Some(transaction_id.as_str())
                    {
                        me.process_runtime_deletions(&scope).await;
                    }
                    return;
                }
                if !matches!(retirement.as_str(), "PENDING" | "DRAINING") {
                    return;
                }
                tokio::select! {
                    _ = me.gen_changed.notified() => {}
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                }
                if !me.core_running() {
                    continue;
                }
                let Ok(client) = me.runtime_management_client(generation).await else {
                    continue;
                };
                if paired_runtime_capabilities(&client, &pairing)
                    .await
                    .is_err()
                {
                    continue;
                }
                match client
                    .get_runtime_config_status(daemon::RuntimeConfigStatusRequest {
                        contract_version: 1,
                        transaction_id: transaction_id.clone(),
                        runtime_incarnation: expected.incarnation.clone(),
                    })
                    .await
                {
                    Ok(status)
                        if status.contract_version == 1
                            && status.lookup_state == daemon::RuntimeLookupState::Found as i32
                            && status.active.as_ref().is_some_and(|active| {
                                active.incarnation == expected.incarnation
                            }) =>
                    {
                        let Some(operation) = status.operation.clone() else {
                            return;
                        };
                        if operation.transaction_id != transaction_id
                            || operation.candidate_digest != candidate_digest
                            || !identity_equal(operation.before.as_ref(), Some(&expected))
                            || !matches!(operation.state, x if x == daemon::RuntimeOperationState::Committed as i32 || x == daemon::RuntimeOperationState::CommittedDurabilityPending as i32)
                        {
                            return;
                        }
                        let observed = {
                            let _publication = me.gate.lock_generation_publication();
                            me.runtime_config_apply.lock().ok().and_then(|mut state| {
                                let original =
                                    state.native_retirements.get(&transaction_id)?.clone();
                                state.refresh_native_retirement(
                                    &original,
                                    &daemon::RuntimeConfigStatus {
                                        operation: Some(operation.clone()),
                                        ..status
                                    },
                                )
                            })
                        };
                        let Some(observed) = observed else {
                            return;
                        };
                        retirement = observed.retirement_state.unwrap_or_default();
                        #[cfg(target_os = "android")]
                        if !me
                            .acknowledge_android_tailscale_retirement(&retiring, &retirement)
                            .await
                        {
                            retirement = "UNKNOWN".into();
                        }
                        me.observe_tailscale_retirement(tailscale_claim.as_ref(), &retirement);
                        me.push_pending_changes();
                    }
                    Ok(_) => return, // Expired/unknown receipts leave the journal intact.
                    Err(_) => continue,
                }
            }
        });
    }

    pub(super) fn saved_settings_revert_token(
        &self,
        desired: &Value,
        running: &Value,
    ) -> Result<Option<String>, SavedCommitError> {
        if self.has_uncommitted_rule_content() {
            return Ok(None);
        }
        let generation = self.gate.generation();
        self.gate
            .with_current_generation(generation, |live| {
                if live.is_busy() || !self.saved_settings_revert_ready() {
                    return Ok(None);
                }
                let endpoints = self.saved_revert_endpoint_ids();
                self.config
                    .try_preview_saved_revert(desired, running, |removed_resources| {
                        let restored = restored_proxy_settings(
                            desired,
                            running,
                            &endpoints,
                            removed_resources,
                            self.config.dir(),
                        )?;
                        Some(saved_settings_receipt(
                            generation,
                            self.config.saved_revision(),
                            desired,
                            running,
                            &restored,
                        ))
                    })
            })
            .unwrap_or(Ok(None))
    }

    pub(crate) async fn revert_saved_proxy_settings(
        &self,
        token: &str,
        on_log_level_restored: impl FnOnce(&str) + Send,
    ) -> bool {
        use crate::runtime::config::Decision;

        let _serial = self.switch_serial.lock().await;
        let _publication = self.gate.lock_generation_publication();
        // A watcher may have accepted a file whose content is absent from R.
        if self.has_uncommitted_rule_content() {
            return false;
        }
        let generation = self.gate.generation();
        self.gate
            .with_current_generation(generation, |live| {
                if live.is_busy() || !self.saved_settings_revert_ready() {
                    return false;
                }
                let Some(running) = self.current_config_snapshot() else {
                    return false;
                };
                let endpoints = self.saved_revert_endpoint_ids();
                let result = self.config.try_update_saved(
                    &running,
                    |desired, removed_resources| {
                        let Some(restored) = restored_proxy_settings(
                            desired,
                            &running,
                            &endpoints,
                            removed_resources,
                            self.config.dir(),
                        ) else {
                            return Decision::Skip(false);
                        };
                        if saved_settings_receipt(
                            generation,
                            self.config.saved_revision(),
                            desired,
                            &running,
                            &restored,
                        ) != token
                        {
                            return Decision::Skip(false);
                        }
                        let log_level_changed = desired.get("logLevel") != restored.get("logLevel");
                        *desired = restored;
                        Decision::Write(log_level_changed)
                    },
                    |log_level_changed, saved| {
                        if *log_level_changed {
                            if let Some(level) = saved.get("logLevel").and_then(Value::as_str) {
                                on_log_level_restored(level);
                            }
                        }
                    },
                );
                matches!(result, Ok((_, Some(_))))
            })
            .unwrap_or(false)
    }

    fn saved_settings_revert_ready(&self) -> bool {
        self.core_running()
            && self
                .pending_force_restart
                .try_read()
                .is_ok_and(|pending| pending.is_none())
            && self
                .runtime_config_apply
                .try_lock()
                .is_ok_and(|state| state.pending.is_none())
    }

    fn saved_revert_endpoint_ids(&self) -> BTreeSet<String> {
        self.switch_snapshot
            .read()
            .ok()
            .and_then(|snapshot| {
                let snapshot = snapshot.as_ref()?;
                Some(
                    snapshot
                        .id_to_tag
                        .iter()
                        .filter(|(_, tag)| snapshot.endpoint_tags.contains(*tag))
                        .map(|(id, _)| id.clone())
                        .collect(),
                )
            })
            .unwrap_or_default()
    }

    #[cfg(any(desktop, test))]
    pub(crate) fn takeover_preview(&self) -> Option<(TakeoverApplyOwner, bool)> {
        let (desired, owner) = self
            .config
            .try_with_saved_commit(|desired| {
                (
                    desired.clone(),
                    TakeoverApplyOwner {
                        saved_revision: self.config.saved_revision(),
                        generation: self.core_generation(),
                        intent: self.selector_reconcile.intent_generation(),
                    },
                )
            })
            .ok()?;
        let pending = self.pending_changes_against(Some(&desired)).pending_apply;
        self.config
            .try_with_saved_commit(|_| {
                (self.takeover_owner_is_live(owner)
                    && self.saved_revision_matches(Some(owner.saved_revision)))
                .then_some((owner, pending))
            })
            .ok()
            .flatten()
    }

    #[cfg(any(desktop, test))]
    pub(crate) fn takeover_owner_is_live(&self, owner: TakeoverApplyOwner) -> bool {
        self.gate.try_idle_generation() == Some(owner.generation)
            && self.status.try_read().is_ok_and(|status| status.running)
            && self.selector_intent_is_current(owner.intent)
    }

    #[cfg(any(desktop, test))]
    pub(crate) async fn apply_owned_takeover(
        self: &Arc<Self>,
        owner: TakeoverApplyOwner,
    ) -> RuntimeApplyResult {
        let _serial = self.switch_serial.lock().await;
        let desired = self
            .config
            .try_with_saved_commit(|desired| {
                (self.takeover_owner_is_live(owner)
                    && self.saved_revision_matches(Some(owner.saved_revision)))
                .then(|| desired.clone())
            })
            .ok()
            .flatten();
        let Some(desired) = desired else {
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        };
        if !self.runtime_config_apply.lock().is_ok_and(|state| {
            state.pending.as_ref().is_none_or(|pending| {
                pending.desired == desired
                    && pending.saved_revision == Some(owner.saved_revision)
                    && pending.generation == owner.generation
                    && pending.intent == owner.intent
            })
        }) {
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        }
        let saved_owner = StagedSaveOwner {
            generation: owner.generation,
            intent: owner.intent,
            revision: owner.saved_revision,
        };
        Box::pin(self.apply_runtime_candidate_with_policy(
            desired.clone(),
            Some(&desired),
            Some(saved_owner),
            false,
            true,
            RuntimeApplyRejectionFeedback::None,
        ))
        .await
    }

    pub(crate) async fn apply_pending_transaction(
        self: &Arc<Self>,
        confirmation: Option<String>,
    ) -> RuntimeApplyResult {
        if let Some(token) = confirmation {
            return self.confirm_runtime_restart(token, None).await;
        }
        self.apply_pending_saved(None).await
    }

    pub(super) async fn apply_pending_saved(
        self: &Arc<Self>,
        expected: Option<StagedSaveOwner>,
    ) -> RuntimeApplyResult {
        let _serial = self.switch_serial.lock().await;
        if self.config.has_staged_pending() {
            return RuntimeApplyResult::status("blockedByStaged");
        }
        let (candidate, revision) = match self
            .config
            .with_current(|saved| (saved.clone(), self.config.saved_revision()))
        {
            Ok(saved) => saved,
            Err(_) => return RuntimeApplyResult::status("rejected"),
        };
        // A queued click must still refer to its own save, even after an equal-byte rewrite.
        let owner = match expected {
            Some(owner) if owner.revision != revision || !owner.is_current(self) => {
                return RuntimeApplyResult::status("conflict");
            }
            Some(owner) => owner,
            None => StagedSaveOwner::capture(self, revision),
        };
        // An ordinary Apply may offer a restart. Only confirmation authorizes it.
        // A stopped session still owns offline cleanup, not a live revision.
        let live = self.core_running() && !self.provider_exited();
        let mut result = Box::pin(self.apply_runtime_candidate_with_policy(
            candidate.clone(),
            Some(&candidate),
            live.then_some(owner),
            false,
            false,
            RuntimeApplyRejectionFeedback::None,
        ))
        .await;
        self.schedule_tailscale_replay(&mut result, owner, false);
        result
    }

    /// The published operation is retained until its own durable receipt arrives.
    /// A newer draft is not a new saved revision and is never part of this retry.
    pub(crate) fn persistence_retry_offer(&self) -> Option<String> {
        let (id, generation, intent, revision) = {
            let state = self.runtime_config_apply.lock().ok()?;
            let pending = state.pending.as_ref().filter(|op| op.published)?;
            (
                pending.plan.transaction_id.clone(),
                pending.generation,
                pending.intent,
                pending.saved_revision,
            )
        };
        (self.selector_operation_is_current(generation, intent)
            && self.saved_revision_matches(revision))
        .then_some(id)
    }

    #[cfg(desktop)]
    pub(crate) fn host_retry_offer(&self) -> Option<host_effects::HostRetryOwner> {
        let owner = self
            .runtime_config_apply
            .try_lock()
            .ok()?
            .host
            .retry_owner()?;
        let matches = self.saved_revision_matches(Some(owner.saved_revision))
            && self.selector_operation_is_current(owner.generation, owner.intent);
        matches.then_some(owner)
    }

    #[cfg(desktop)]
    pub(crate) async fn review_host_retry(
        self: &Arc<Self>,
        owner: host_effects::HostRetryOwner,
    ) -> RuntimeApplyResult {
        let _serial = self.switch_serial.lock().await;
        if self.config.has_staged_pending() {
            return RuntimeApplyResult::status("blockedByStaged");
        }
        let candidate = self
            .config
            .try_with_saved_commit(|desired| {
                (self.saved_revision_matches(Some(owner.saved_revision))
                    && self.selector_operation_is_current(owner.generation, owner.intent)
                    && self
                        .runtime_config_apply
                        .try_lock()
                        .is_ok_and(|state| state.host.retry_matches_desired(&owner, desired)))
                .then(|| desired.clone())
            })
            .ok()
            .flatten();
        let Some(candidate) = candidate else {
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        };
        if self.current_config_snapshot().as_ref() != Some(&candidate) {
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        }
        let saved = StagedSaveOwner {
            generation: owner.generation,
            intent: owner.intent,
            revision: owner.saved_revision,
        };
        let mut left = None;
        let result = Box::pin(self.prepare_runtime_candidate_inner(
            candidate.clone(),
            Some(&candidate),
            Some(saved),
            true,
            false,
            false,
            RuleSourceRecovery::Disabled,
            true,
            &mut left,
        ))
        .await;
        match result {
            Err(result) => self.runtime_native_result(*result),
            Ok(_) => self.runtime_native_result(RuntimeApplyResult::status("conflict")),
        }
    }

    /// Confirmation is bound to the exact candidate, running projection,
    /// generation and selection intent for both explicit and automatic restarts.
    async fn confirm_runtime_restart(
        self: &Arc<Self>,
        token: String,
        origin: Option<TailscaleRebuildOrigin>,
    ) -> RuntimeApplyResult {
        let _serial = self.switch_serial.lock().await;
        let choice = self
            .runtime_config_apply
            .lock()
            .ok()
            .and_then(|mut state| state.restart.take_if(|choice| choice.token == token));
        let Some(choice) = choice else {
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        };
        let baseline = self
            .runtime_config_baseline
            .read()
            .ok()
            .and_then(|value| value.clone());
        let Some(baseline) = baseline.filter(|value| value.generation == choice.generation) else {
            return self.remember_runtime_result(RuntimeApplyResult::status("unconfirmed"));
        };
        let Ok(client) = self.runtime_management_client(choice.generation).await else {
            return self.remember_runtime_result(RuntimeApplyResult::status("unconfirmed"));
        };
        if let Err(result) = paired_runtime_capabilities(&client, &baseline.pairing).await {
            return self.remember_runtime_result(*result);
        }
        self.commit_confirmed_runtime_restart(choice, origin)
    }

    /// Accepts a restart choice on the user's behalf exactly once. Token and
    /// revision fences stay with the confirmed path; a refused token returns as-is.
    pub(crate) async fn apply_required_restart(
        self: &Arc<Self>,
        result: RuntimeApplyResult,
    ) -> RuntimeApplyResult {
        self.apply_required_restart_from(result, None).await
    }

    async fn apply_required_restart_from(
        self: &Arc<Self>,
        result: RuntimeApplyResult,
        origin: Option<TailscaleRebuildOrigin>,
    ) -> RuntimeApplyResult {
        let token = match &result.restart_confirmation {
            Some(token) if result.status == "restartRequired" => token.clone(),
            _ => return result,
        };
        let confirmed = Box::pin(self.confirm_runtime_restart(token, origin)).await;
        self.settle_automatic_restart(confirmed, result.reasons)
    }

    fn settle_automatic_restart(
        &self,
        mut confirmed: RuntimeApplyResult,
        reasons: Vec<RuntimeApplyReason>,
    ) -> RuntimeApplyResult {
        if confirmed.status == "restartRequired" {
            log::warn!("automatic restart confirmation asked for another restart");
            return self.remember_runtime_result(RuntimeApplyResult::rejected(
                "AUTOMATIC_RESTART_REPEATED",
                "runtime.restart",
            ));
        }
        // Only the scheduled restart carries the marker; its ready or failed
        // lifecycle event (same apply_id) still settles the outcome.
        if confirmed.status == "applied" {
            confirmed.auto_rebuilt = true;
            confirmed.reasons = reasons;
        }
        confirmed
    }

    pub(crate) fn cancel_runtime_restart_choice(&self, token: &str) -> RuntimeApplyResult {
        let Ok(mut state) = self.runtime_config_apply.lock() else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        if state
            .restart
            .take_if(|choice| choice.token == token)
            .is_none()
        {
            return RuntimeApplyResult::status("conflict");
        }
        RuntimeApplyResult::status("cancelled")
    }

    // The local D/R/generation/intent checks occur AFTER the protocol await too.
    // Caller holds switch_serial; this retains the existing atomic dispatch claim.
    fn commit_confirmed_runtime_restart(
        self: &Arc<Self>,
        choice: RestartChoice,
        origin: Option<TailscaleRebuildOrigin>,
    ) -> RuntimeApplyResult {
        let id = self.force_restart_seq.fetch_add(1, Ordering::SeqCst);
        let accepted = self
            .config
            .try_with_saved_commit(|desired| {
                if desired != &choice.candidate
                    || self.config.saved_revision() != choice.saved_revision
                {
                    return false;
                }
                self.selector_reconcile.with_intent_claim(|intent| {
                    if intent != choice.intent
                        || !self.selector_operation_is_current(choice.generation, intent)
                        || self.gate.is_busy()
                        || self.current_config_snapshot().as_ref() != Some(&choice.running)
                    {
                        return false;
                    }
                    let Ok(mut pending) = self.pending_force_restart.write() else {
                        return false;
                    };
                    self.debounced.invalidate_pending();
                    *pending = Some((
                        id,
                        choice.candidate,
                        super::ForceRestartSource::Confirmed {
                            intent_generation: choice.intent,
                            saved_revision: choice.saved_revision,
                        },
                    ));
                    if let Some(origin) = origin {
                        self.runtime_apply_events.send_modify(|observed| {
                            observed.tailscale_rebuild = Some(TailscaleRebuildReceipt {
                                owner: StagedSaveOwner {
                                    generation: choice.generation,
                                    intent: choice.intent,
                                    revision: choice.saved_revision,
                                },
                                origin,
                                apply_id: id,
                            });
                        });
                    }
                    self.gate.set_force_restart(id);
                    true
                })
            })
            .unwrap_or(false);
        if !accepted {
            return self.remember_runtime_result(RuntimeApplyResult::status("conflict"));
        }
        self.schedule_restart_for_generation(choice.generation);
        let mut result = RuntimeApplyResult::status("applied");
        result.apply_id = Some(id);
        {
            result.scheduled_restart_generation = Some(choice.generation);
        }
        result.runtime_generation = Some(choice.generation);
        result.selection_intent_generation = Some(choice.intent);
        self.runtime_native_result(result)
    }

    #[cfg(any(test, feature = "native-production-verification"))]
    pub(super) fn restart_choice_for_test(&self) -> RuntimeApplyResult {
        let candidate = self.config.current().expect("test desired configuration");
        self.restart_choice(
            &candidate,
            "structuralChange",
            vec!["inbounds".into()],
            self.gate.generation(),
            self.selector_reconcile.intent_generation(),
        )
    }

    #[cfg(test)]
    pub(super) async fn apply_confirmed_for_test(self: &Arc<Self>) -> (&'static str, Option<u64>) {
        let result = self.restart_choice_for_test();
        let result = if self
            .core_binary_override
            .lock()
            .ok()
            .is_some_and(|value| value.is_none())
        {
            // Lifecycle unit fixtures have no executable or RPC peer. Exercise
            // their local claim directly; actual injected cores always take the
            // production authenticated confirmation path below.
            let _serial = self.switch_serial.lock().await;
            let choice = self
                .runtime_config_apply
                .lock()
                .ok()
                .and_then(|mut state| state.restart.take());
            match choice {
                Some(choice) => self.commit_confirmed_runtime_restart(choice, None),
                None => result,
            }
        } else {
            match result.restart_confirmation.clone() {
                Some(token) => self.apply_pending_transaction(Some(token)).await,
                None => result,
            }
        };
        (result.status, result.apply_id)
    }

    /// Explicit user recovery of one retained transaction. Never saves new D,
    /// replans, replays Apply, restarts, or retries a callback from the polling path.
    pub(crate) async fn retry_runtime_persistence(
        self: &Arc<Self>,
        transaction_id: String,
    ) -> RuntimeApplyResult {
        let _serial = self.switch_serial.lock().await;
        let pending = self
            .runtime_config_apply
            .lock()
            .ok()
            .and_then(|state| state.pending.clone());
        let Some(pending) = pending else {
            // A status poll may have completed the same receipt while this
            // explicit Retry waited for switch_serial. Return that exact terminal
            // result without invoking any callback or applying a different graph.
            if self.core_running() && !self.gate.is_busy() {
                if let Some(result) = self.runtime_config_apply.lock().ok().and_then(|state| {
                    let cached = state.core_receipt_for(&transaction_id, self.gate.generation())?;
                    terminal_persistence_receipt(
                        Some(&cached),
                        &transaction_id,
                        self.gate.generation(),
                        self.selector_reconcile.intent_generation(),
                    )
                }) {
                    let Some(generation) = result.runtime_generation else {
                        return self
                            .runtime_native_result(RuntimeApplyResult::status("unconfirmed"));
                    };
                    if let Err(error) = self.verify_cached_runtime_pairing(generation).await {
                        return self.runtime_native_result(*error);
                    }
                    let mut result = result;
                    self.annotate_runtime_host_result(&mut result);
                    return result;
                }
            }
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        };
        if pending.plan.transaction_id != transaction_id {
            return self.runtime_native_result(RuntimeApplyResult::status("conflict"));
        }
        let mut result = self.retry_runtime_persistence_inner(&pending).await;
        result.transaction_id = Some(transaction_id);
        result.runtime_generation = Some(pending.generation);
        result.selection_intent_generation = Some(pending.intent);
        if let Some(owner) = pending.staged_save_owner().filter(|_| {
            result.status == "conflict"
                && (!self.selector_operation_is_current(pending.generation, pending.intent)
                    || !self.saved_revision_matches(pending.saved_revision))
        }) {
            self.retain_staged_save_recovery_receipt(owner, &mut result);
        }
        self.remember_runtime_result(result)
    }

    async fn retry_runtime_persistence_inner(
        self: &Arc<Self>,
        pending: &PendingOperation,
    ) -> RuntimeApplyResult {
        if self.gate.is_busy()
            || !self.core_running()
            || !self.selector_operation_is_current(pending.generation, pending.intent)
            || !self.saved_revision_matches(pending.saved_revision)
        {
            return RuntimeApplyResult::status("conflict");
        }
        if pending.api_handoff.as_ref().is_some_and(|h| !h.confirmed()) {
            let observed = self
                .reconcile_runtime_operation(&pending.api_handoff.as_ref().unwrap().origin, pending)
                .await;
            if !pending.api_handoff.as_ref().unwrap().confirmed() {
                return observed;
            }
        }
        let Ok(client) = self.runtime_management_client(pending.generation).await else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        if let Err(result) = paired_runtime_capabilities(&client, &pending.pairing).await {
            return *result;
        }
        let Some(expected) = pending.plan.expected.as_ref() else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        let status = match client
            .get_runtime_config_status(daemon::RuntimeConfigStatusRequest {
                contract_version: 1,
                transaction_id: pending.plan.transaction_id.clone(),
                runtime_incarnation: expected.incarnation.clone(),
            })
            .await
        {
            Ok(status) => status,
            Err(_) => return RuntimeApplyResult::status("unconfirmed"),
        };
        let Some(request) = persistence_retry_request(&pending.plan, &status) else {
            return RuntimeApplyResult::status("conflict");
        };
        if self.gate.is_busy()
            || !self.selector_operation_is_current(pending.generation, pending.intent)
            || !self.saved_revision_matches(pending.saved_revision)
        {
            return RuntimeApplyResult::status("conflict");
        }
        let Some(operation) = status.operation else {
            return RuntimeApplyResult::status("unconfirmed");
        };
        // A successful regeneration callback needs only the separate durable-D
        // acknowledgement. Otherwise invoke the host with NO D/intent claim held.
        let operation = if operation.durable || operation.owner_reload_acknowledged {
            operation
        } else {
            match client.retry_runtime_persistence(request.clone()).await {
                Ok(operation) => operation,
                Err(RuntimeConfigError::Unsupported(_)) => {
                    let mut result = RuntimeApplyResult::status("unconfirmed");
                    result.reasons.push(RuntimeApplyReason {
                        code: "PERSISTENCE_RETRY_UNSUPPORTED",
                        path: "persistence".into(),
                    });
                    return result;
                }
                Err(_) => {
                    // Unknown outcome: only read the same receipt, never resend.
                    return self.reconcile_runtime_operation(&client, pending).await;
                }
            }
        };
        if !identity_equal(operation.active.as_ref(), request.active.as_ref())
            || operation.control_revision != request.control_revision
            || operation.persistence_mode != request.persistence_mode
        {
            return RuntimeApplyResult::status("unconfirmed");
        }
        match self
            .acknowledge_regeneration_owner(pending, operation)
            .await
        {
            Ok(operation) => {
                self.settle_runtime_operation_with_physical_verification(pending, operation)
                    .await
            }
            Err(error) => *error,
        }
    }

    /// Explicit native-retirement observation is separate from ordinary D/Core
    /// status recovery. It never acknowledges persistence or publishes R, even
    /// when the same original transaction still has an active D owner.
    pub(crate) async fn runtime_native_retirement_status(
        self: &Arc<Self>,
        transaction_id: String,
    ) -> RuntimeApplyResult {
        let _serial = self.switch_serial.lock().await;
        let original = self
            .runtime_config_apply
            .lock()
            .ok()
            .and_then(|state| state.native_retirements.get(&transaction_id).cloned());
        let mut result = match original {
            Some(original) => self.refresh_runtime_native_retirement(original).await,
            None => RuntimeApplyResult::status("conflict"),
        };
        result.transaction_id = Some(transaction_id);
        self.annotate_runtime_host_result(&mut result);
        result
    }

    /// Reconcile the original D/Core owner without replanning or resubmitting
    /// Apply. The established app-authoritative owner acknowledgement remains
    /// automatic when its original provider callback becomes ready.
    pub(crate) async fn runtime_apply_status(
        self: &Arc<Self>,
        transaction_id: String,
    ) -> RuntimeApplyResult {
        let mut result = self
            .runtime_apply_status_inner(transaction_id.clone(), None)
            .await;
        result.transaction_id = Some(transaction_id);
        self.annotate_runtime_host_result(&mut result);
        result
    }

    async fn runtime_apply_status_inner(
        self: &Arc<Self>,
        transaction_id: String,
        abort_recovery: Option<(StagedSaveOwner, Instant)>,
    ) -> RuntimeApplyResult {
        let _serial = self.switch_serial.lock().await;
        self.runtime_apply_status_locked(transaction_id, abort_recovery)
            .await
    }

    /// Serialize the revision check and write with the original Core transaction.
    pub(crate) async fn lock_config_write(
        self: &Arc<Self>,
    ) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let guard = self.lock_config_patch().await;
        let transaction = {
            let state = self.runtime_config_apply.lock().ok()?;
            let Some(pending) = &state.pending else {
                return Some(guard);
            };
            if pending.published {
                return None;
            }
            pending.plan.transaction_id.clone()
        };
        // Recover a lost response once. Retrying persistence stays explicit.
        Box::pin(self.runtime_apply_status_locked(transaction, None)).await;
        self.runtime_config_apply
            .lock()
            .ok()?
            .pending
            .is_none()
            .then_some(guard)
    }

    async fn runtime_apply_status_locked(
        self: &Arc<Self>,
        transaction_id: String,
        abort_recovery: Option<(StagedSaveOwner, Instant)>,
    ) -> RuntimeApplyResult {
        if !self.core_running() {
            return RuntimeApplyResult::status("skipped");
        }
        let pending = self
            .runtime_config_apply
            .lock()
            .ok()
            .and_then(|state| state.pending.clone());
        let original = self
            .runtime_config_apply
            .lock()
            .ok()
            .and_then(|state| state.native_retirements.get(&transaction_id).cloned());
        // An original active D owner must keep its established automatic
        // acknowledgement path, independently of sticky native UNKNOWN. Only
        // the explicit native-only entry above may bypass that D recovery.
        if let Some(original) = original.filter(|_| {
            pending.as_ref().is_none_or(|pending| {
                pending.plan.transaction_id != transaction_id
                    || pending.generation != self.gate.generation()
            })
        }) {
            return self.refresh_runtime_native_retirement(original).await;
        }
        let Some(pending) = pending else {
            let generation = self.gate.generation();
            let cached = self
                .runtime_config_apply
                .lock()
                .ok()
                .and_then(|state| state.core_receipt_for(&transaction_id, generation));
            let Some(cached) = cached else {
                return RuntimeApplyResult::status("conflict");
            };
            if let Err(error) = self.verify_cached_runtime_pairing(generation).await {
                return *error;
            }
            return cached;
        };
        if pending.plan.transaction_id != transaction_id
            || pending.generation != self.gate.generation()
        {
            return RuntimeApplyResult::status("conflict");
        }
        let client = if let Some(h) = pending.api_handoff.as_ref().filter(|h| !h.confirmed()) {
            h.origin.clone()
        } else {
            match self.runtime_management_client(pending.generation).await {
                Ok(client) => client,
                Err(_) => return RuntimeApplyResult::status("unconfirmed"),
            }
        };
        let owner = pending.staged_save_owner();
        let feedback = pending.rejection_feedback;
        let result = self.reconcile_runtime_operation(&client, &pending).await;
        if let Some((admitted, deadline)) = abort_recovery.filter(|_| pending.auto_rebuild) {
            if let Some(abort) = result.reasons.iter().find(|reason| {
                reason.code == "ABORTED_DEGRADED"
                    || (Instant::now() >= deadline && reason.code == "ABORTING_UNAPPLIED")
            }) {
                // Restart the exact edit whose Apply failed. A newer save or
                // selector intent must never lend it authority to stop Core.
                let mut restart = self.restart_choice_at_revision(
                    &pending.candidate,
                    abort.code,
                    vec![abort.path.clone()],
                    admitted.generation,
                    admitted.intent,
                    Some(admitted.revision),
                );
                if restart.status == "restartRequired" {
                    restart.reasons = result.reasons;
                }
                restart.tailscale_replay = pending.tailscale_replay;
                return restart;
            }
        }
        // The foreground switch reports its own terminal receipt. Only this
        // status path reports a previously pending selection to its source.
        if let (RuntimeApplyRejectionFeedback::SelectedExit(source), Some(owner)) = (
            feedback,
            owner.filter(|owner| {
                result.rejected_selection_revision == Some(owner.revision)
                    && !self.gate.is_busy()
                    && owner.is_current(self)
            }),
        ) {
            #[cfg(mobile)]
            if source == ExitSelectionSource::Renderer {
                self.notify_native_service(super::NativeServiceEvent::SelectionRejected {
                    generation: owner.generation,
                    intent: owner.intent,
                });
            }
            if let Some(emitter) = self.error_emitter.get() {
                emitter.emit_runtime_selection_rejected(owner.intent, source);
            }
        }
        self.remember_runtime_result(result)
    }

    pub(super) fn runtime_result_outcome(result: &RuntimeApplyResult) -> SwitchOutcome {
        match result.status {
            "hotApplied" | "hotDurabilityPending" => SwitchOutcome::HotSwitched,
            "skipped" => SwitchOutcome::NotRunning,
            "unconfirmed" if result.tracked_selection_pending => {
                SwitchOutcome::PendingReconciliation
            }
            "conflict" | "unconfirmed" | "nativeCleanupUnknown" => SwitchOutcome::Pending,
            "rejected" => match result.rejected_selection_revision {
                Some(saved_revision) => SwitchOutcome::Rejected { saved_revision },
                None => SwitchOutcome::Deferred,
            },
            _ => SwitchOutcome::Deferred,
        }
    }
}

const REVERTIBLE_PROXY_SETTINGS: &[&str] = &[
    "proxyMode",
    "proxyModeType",
    "mixedPort",
    "controlPort",
    "httpPort",
    "allowLan",
    "singboxDashboard",
    "tunConfig",
    "dnsConfig",
    "logLevel",
    "disableLogFile",
    "fakeIpFilter",
    "fakeIpFilterList",
    "blockBrowserDoh",
    "browserDohList",
    "blockQuic",
    "webrtcLeakProtection",
    "bypassLAN",
    "bypassLANList",
    "enableIPv6",
    "networkInterfaces",
    "tlsFragment",
    "utlsPolicy",
];

// Restore both rule planes and their shared dependencies in the same write.
// Older documents use the compatibility rule collections instead of trafficRules.
const REVERTIBLE_POLICIES: &[&str] = &[
    "customRules",
    "policyRules",
    "trafficRules",
    "routeRuleOrder",
    "regionRouting",
    "appRoutingEnabled",
    "appRules",
    "customAppPresets",
    "networkProfiles",
    "dnsRules",
    "dnsRuleOrder",
    "dnsServers",
    "dnsServerGroups",
    "dnsDefaults",
];

fn running_selection_available(desired: &Value, running: &Value) -> bool {
    // Only restore the selection pair if its running target still exists.
    use polaris_config_engine::user_config::dns_constants::{
        is_block_selection, is_direct_selection,
    };
    running
        .get("selectedServerId")
        .and_then(Value::as_str)
        .is_none_or(|id| {
            is_direct_selection(Some(id))
                || is_block_selection(Some(id))
                || desired
                    .get("servers")
                    .and_then(Value::as_array)
                    .is_some_and(|nodes| {
                        nodes
                            .iter()
                            .any(|node| node.get("id").and_then(Value::as_str) == Some(id))
                    })
        })
}

fn restore_value(document: &mut serde_json::Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value {
        document.insert(key.to_owned(), value.clone());
    } else {
        document.remove(key);
    }
}

fn restore_rule_remarks(restored: &mut Value, saved: &Value) {
    let remarks: BTreeMap<_, _> = saved
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|rule| Some((rule.get("id")?.as_str()?, rule.get("remarks"))))
        .collect();
    for rule in restored
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        if let Some(remark) = rule
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| remarks.get(id))
        {
            restore_value(rule, "remarks", *remark);
        }
    }
}

fn rule_resource_file_survives(resource: &Value, rule_dir: &Path) -> Option<()> {
    use polaris_config_engine::user_config::builtin_geo_rulesets::is_valid_srs_file;

    let name = Path::new(resource.get("fileName").and_then(Value::as_str)?);
    let mut parts = name.components();
    if !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
        return None;
    }
    let path = rule_dir.join(name);
    (path.is_file()
        && (resource.get("format").and_then(Value::as_str) != Some("binary")
            || is_valid_srs_file(&path)))
    .then_some(())
}

fn rule_resource_required(config: &UserConfig, id: &str, config_dir: &Path) -> bool {
    use polaris_config_engine::user_config::{
        builtin_geo_rulesets::{find_builtin, is_valid_srs_file},
        is_resource_referenced,
        rule::RuleType,
        rules::rule_conditions,
        RefScanInput,
    };

    let traffic = config.effective_traffic_rules();
    let dns = config.effective_dns_rules();
    // The compiler resolves geo tags through the seeded file before consulting
    // a same-tag download. An explicit res:<id> still names the downloaded row.
    if let Some(builtin) = find_builtin(id) {
        if !is_valid_srs_file(&config_dir.join("rules").join(builtin.file_name)) {
            return true;
        }
    } else if is_resource_referenced(
        id,
        &RefScanInput {
            custom_rules: traffic,
            app_rules: &config.app_rules,
            custom_app_presets: &config.custom_app_presets,
        },
    ) || is_resource_referenced(
        id,
        &RefScanInput {
            custom_rules: dns,
            ..RefScanInput::default()
        },
    ) {
        return true;
    }

    // Core-facing matchers also accept rule-set values with surrounding spaces.
    traffic
        .iter()
        .chain(dns)
        .filter(|rule| rule.enabled)
        .any(|rule| {
            rule_conditions(rule).iter().any(|condition| {
                condition.type_field == RuleType::RuleSet
                    && condition
                        .values
                        .iter()
                        .any(|value| value.trim().strip_prefix("res:") == Some(id))
            })
        })
}

fn tailscale_runtime_reverts<'a>(
    desired: &Value,
    running: &'a Value,
    endpoints: &BTreeSet<String>,
) -> Vec<(usize, &'static str, Option<&'a Value>)> {
    use crate::runtime::tailscale_login_core::saved_tailscale_identity_epoch;

    let Some(saved_nodes) = desired.get("servers").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(running_nodes) = running.get("servers").and_then(Value::as_array) else {
        return Vec::new();
    };
    if endpoints.is_empty() || saved_nodes == running_nodes {
        return Vec::new();
    }

    let local_tailscale = |node: &Value| {
        node.get("protocol").and_then(Value::as_str) == Some("tailscale")
            && node
                .get("subscriptionId")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
    };
    let mut patches = Vec::new();
    for (index, saved) in saved_nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| local_tailscale(node))
    {
        let Some(id) = saved
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| endpoints.contains(*id))
        else {
            continue;
        };
        let same_id = |node: &&Value| node.get("id").and_then(Value::as_str) == Some(id);
        let mut matches = running_nodes.iter().filter(same_id);
        let Some(before) = matches.next().filter(|node| local_tailscale(node)) else {
            continue;
        };
        let on_demand = |node: &Value| {
            node.get("onDemand")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let revert_demand = on_demand(saved) != on_demand(before);
        // Prior grants may target an account that a newly saved key will replace.
        let revert_policy = saved.get("meshInboundPolicy") != before.get("meshInboundPolicy")
            && [
                "/tailscaleSettings/authKey",
                "/tailscaleSettings/retainedAuthKey",
            ]
            .iter()
            .all(|path| saved.pointer(path) == before.pointer(path));
        if (!revert_demand && !revert_policy)
            || matches.next().is_some()
            || saved_nodes.iter().filter(same_id).take(2).count() != 1
            || [
                "/tailscaleSettings/controlUrl",
                "/tailscaleSettings/sourceTag",
                "/tailscaleSettings/ephemeral",
            ]
            .iter()
            .any(|path| saved.pointer(path) != before.pointer(path))
            || !matches!(
                (saved_tailscale_identity_epoch(desired, id), saved_tailscale_identity_epoch(running, id)),
                (Ok(desired), Ok(running)) if desired == running
            )
        {
            continue;
        }
        if revert_demand {
            patches.push((index, "onDemand", before.get("onDemand")));
        }
        if revert_policy {
            patches.push((index, "meshInboundPolicy", before.get("meshInboundPolicy")));
        }
    }
    patches
}

fn restored_proxy_settings(
    desired: &Value,
    running: &Value,
    endpoints: &BTreeSet<String>,
    removed_resources: &[(&str, Option<Value>)],
    config_dir: &Path,
) -> Option<Value> {
    let restore_selection = (desired.get("selectedServerId") != running.get("selectedServerId")
        || desired.get(polaris_store::SELECTION_INTENT_KEY)
            != running.get(polaris_store::SELECTION_INTENT_KEY))
        && running_selection_available(desired, running);
    let mut settings = REVERTIBLE_PROXY_SETTINGS
        .iter()
        .chain(REVERTIBLE_POLICIES)
        .copied()
        .filter(|key| desired.get(key) != running.get(key))
        .peekable();
    let tailscale = tailscale_runtime_reverts(desired, running, endpoints);
    if !restore_selection
        && removed_resources.is_empty()
        && settings.peek().is_none()
        && tailscale.is_empty()
    {
        return None;
    }
    let mut candidate = desired.clone();
    if restore_selection {
        super::hot_switch::copy_selection_projection(&mut candidate, running);
    }
    for (index, key, value) in tailscale {
        restore_value(candidate["servers"][index].as_object_mut()?, key, value);
    }
    let output = candidate.as_object_mut()?;
    for key in settings {
        restore_value(output, key, running.get(key));
        if matches!(
            key,
            "trafficRules" | "dnsRules" | "policyRules" | "customRules"
        ) {
            if let (Some(restored), Some(saved)) = (output.get_mut(key), desired.get(key)) {
                restore_rule_remarks(restored, saved);
            }
        }
    }
    let mut unavailable = Vec::new();
    if !removed_resources.is_empty() {
        // The store writer fences both refresh publication and file cleanup.
        let rule_dir = super::startup::rule_resource_dir(config_dir);
        for &(id, ref resource) in removed_resources {
            if let Some(resource) = resource.as_ref().filter(|record| {
                record.get("id").and_then(Value::as_str) == Some(id)
                    && rule_resource_file_survives(record, &rule_dir).is_some()
            }) {
                output
                    .entry("ruleResources")
                    .or_insert_with(|| Value::Array(Vec::new()))
                    .as_array_mut()?
                    .push(resource.clone());
            } else {
                unavailable.push(id);
            }
        }
    }
    if candidate == *desired {
        return None;
    }
    // Node membership and subscriptions stay current. Refuse to undo policy
    // edits if that would bring back an explicit target since deleted.
    let restore_policy = REVERTIBLE_POLICIES
        .iter()
        .any(|key| desired.get(key) != candidate.get(key));
    if restore_policy || !unavailable.is_empty() {
        let restored = UserConfig::deserialize(&candidate).ok()?;
        if unavailable
            .iter()
            .any(|id| rule_resource_required(&restored, id, config_dir))
        {
            return None;
        }
        if restore_policy {
            let missing = missing_policy_targets(&restored);
            if !missing.is_empty() {
                let saved = UserConfig::deserialize(desired).ok()?;
                if !missing.is_subset(&missing_policy_targets(&saved)) {
                    return None;
                }
            }
        }
    }
    polaris_store::validate::validate_for_save(&candidate).ok()?;
    Some(candidate)
}

fn missing_policy_targets<'a>(
    config: &'a UserConfig,
) -> BTreeSet<(&'static str, &'a str, &'static str, &'a str)> {
    use polaris_config_engine::user_config::auto_select::AutoSelectTarget;
    use polaris_config_engine::user_config::dns_constants::is_sentinel_selection;
    use polaris_config_engine::user_config::rule::RuleAction;

    let nodes: BTreeSet<_> = config
        .servers
        .iter()
        .map(|server| server.id.as_str())
        .collect();
    let subscriptions: BTreeSet<_> = config
        .subscriptions
        .iter()
        .map(|sub| sub.id.as_str())
        .collect();
    let mut missing = BTreeSet::new();
    let mut check = |plane, owner, node: Option<&'a str>, auto: Option<&'a AutoSelectTarget>| {
        if let Some(node) = node.filter(|id| !is_sentinel_selection(Some(id))) {
            if !nodes.contains(node) {
                missing.insert((plane, owner, "node", node));
            }
        }
        if let Some(AutoSelectTarget::Subscription { subscription_id }) = auto {
            if !subscriptions.contains(subscription_id.as_str()) {
                missing.insert((plane, owner, "subscription", subscription_id.as_str()));
            }
        }
    };
    for rule in config.effective_traffic_rules() {
        if rule.enabled && rule.route_action() == Some(RuleAction::Proxy) {
            check(
                "traffic",
                rule.id.as_str(),
                rule.route_target_server_id(),
                rule.route_target_auto_select(),
            );
        }
    }
    for rule in &config.app_rules {
        if rule.enabled && rule.action == RuleAction::Proxy {
            check(
                "app",
                rule.app_id.as_str(),
                rule.target_server_id.as_deref(),
                rule.target_auto_select.as_ref(),
            );
        }
    }
    missing
}

fn saved_settings_receipt(
    generation: u64,
    saved_revision: u64,
    desired: &Value,
    running: &Value,
    restored: &Value,
) -> String {
    use polaris_config_engine::builder::orchestration::stable_stringify;

    let input = stable_stringify(&serde_json::json!([
        generation,
        saved_revision,
        desired,
        running,
        restored
    ]));
    polaris_updater::sha256_hex(input.as_bytes())
}

pub(super) fn user_config_for_runtime_comparison(
    value: Value,
    platform: Platform,
) -> serde_json::Result<UserConfig> {
    let mut config: UserConfig = serde_json::from_value(value)?;
    // Preview and debt describe the running graph. The original document still owns persistence.
    if let std::borrow::Cow::Owned(projected) =
        polaris_config_engine::user_config::rules::project_process_conditions(&config, platform)
    {
        config = projected;
    }
    match platform {
        Platform::Ios => {
            if !config.route_rule_order.is_empty() {
                let active_order = |config: &UserConfig| {
                    config
                        .ordered_traffic_rules()
                        .into_iter()
                        .filter(|rule| rule.enabled && rule.route_action().is_some())
                        .map(|rule| rule.id.clone())
                        .collect::<Vec<_>>()
                };
                let order = active_order(&config);
                config.route_rule_order.clear();
                if order != active_order(&config) {
                    config.route_rule_order = order;
                }
            }
            if !config.dns_rule_order.is_empty() {
                let active_order = |config: &UserConfig| {
                    config
                        .ordered_dns_rules()
                        .into_iter()
                        .filter(|rule| rule.enabled && rule.dns_effect().is_some())
                        .map(|rule| rule.id.clone())
                        .collect::<Vec<_>>()
                };
                let order = active_order(&config);
                config.dns_rule_order.clear();
                if order != active_order(&config) {
                    config.dns_rule_order = order;
                }
            }
        }
        Platform::Mac | Platform::Win | Platform::Linux | Platform::Android | Platform::Other => {}
    }
    config.singbox_dashboard =
        dashboard_enabled_on(platform, config.singbox_dashboard).then_some(true);
    let effective_mode = config.proxy_mode_type.effective_on(platform);
    config.proxy_mode_type = effective_mode;
    config.allow_lan = config.allow_lan.filter(|enabled| *enabled);
    if !effective_mode.is_tun() {
        config.tun_config = None;
    }
    if let Some(tun) = config.tun_config.as_mut() {
        tun.strict_route = emits_tun_strict_route(platform) && tun.strict_route;
        tun.inbound_exclude_cidrs = tun
            .inbound_exclude_cidrs
            .take()
            .filter(|cidrs| !cidrs.is_empty());
    }
    // The disabled list has no runtime effect. When enabled, omission already generates
    // the exact default list, while an explicit empty, edited or reordered list matters.
    if config.bypass_lan == Some(false)
        || config.bypass_lan_list.as_ref().is_some_and(|list| {
            list.iter()
                .map(String::as_str)
                .eq(DEFAULT_BYPASS_LAN.iter().copied())
        })
    {
        config.bypass_lan_list = None;
    }
    let app_routing_enabled = config.app_routing_enabled != Some(false);
    config.app_routing_enabled = Some(app_routing_enabled);
    for rule in &mut config.app_rules {
        // An enabled row can still contribute a native Auto target when the app gate is off.
        if !rule.enabled || (!app_routing_enabled && rule.target_auto_select.is_none()) {
            rule.action = RuleAction::Direct;
        }
    }
    if config.block_browser_doh == Some(true) {
        if let Some(suffixes) = config.browser_doh_list.as_mut() {
            suffixes.retain_mut(|suffix| {
                let Some(normalized) = normalize_token(suffix) else {
                    return false;
                };
                *suffix = normalized;
                true
            });
        }
    } else {
        config.block_browser_doh = None;
        config.browser_doh_list = None;
    }
    if let Some(dns) = config.dns_config.as_mut() {
        dns.optimistic_cache = dns.optimistic_cache.filter(|enabled| *enabled);
    }
    if config.dns_config.as_ref() == Some(&Default::default()) {
        config.dns_config = None;
    }
    for server in &mut config.dns_servers {
        server.name.clear();
    }
    for group in &mut config.dns_server_groups {
        group.name.clear();
    }
    config
        .region_routing
        .get_or_insert_with(default_region_routing);
    if config.subscriptions.len() > 1
        && config
            .subscriptions
            .iter()
            .all(|sub| sub.proxy_bind_interface.is_none())
        && referenced_targets(&config).is_empty()
    {
        config.subscriptions.sort_by(|a, b| a.id.cmp(&b.id));
    }
    Ok(config)
}

const PROXY_LISTENER_PORT_FIELDS: [&str; 2] = ["mixedPort", "httpPort"];

pub(super) fn with_listener_ports(config: &Value, ports: &Value) -> Option<Value> {
    let mut candidate = config.clone();
    for key in PROXY_LISTENER_PORT_FIELDS
        .into_iter()
        .chain(["controlPort"])
    {
        restore_value(candidate.as_object_mut()?, key, ports.get(key));
    }
    Some(candidate)
}

/// Preview of changed host/service controls, not mere TUN/cache presence.
/// Core changes still use Kernel Plan; host DNS needs application-managed restart.
#[cfg(test)]
pub(super) fn structural_runtime_change(old: &Value, new: &Value, platform: Platform) -> bool {
    use polaris_config_engine::user_config::ProxyModeType;

    let effective_takeover = |mode: Option<&Value>| {
        let mode = match mode {
            Some(value) => ProxyModeType::deserialize(value).ok()?,
            None => ProxyModeType::default(),
        };
        Some(mode.effective_on(platform))
    };
    let old_takeover = old.get("proxyModeType");
    let new_takeover = new.get("proxyModeType");
    let effective_takeovers =
        effective_takeover(old_takeover).zip(effective_takeover(new_takeover));
    let takeover_changed =
        old_takeover != new_takeover && effective_takeovers.is_none_or(|(old, new)| old != new);
    let tun_may_be_active =
        effective_takeovers.is_none_or(|(old, new)| old.is_tun() || new.is_tun());
    let non_default_lan = |value: &&Value| !matches!(value, Value::Null | Value::Bool(false));
    let dashboard_enabled = |config: &Value| {
        dashboard_enabled_on(
            platform,
            config.get("singboxDashboard").and_then(Value::as_bool),
        )
    };
    takeover_changed
        || old.get("allowLan").filter(non_default_lan)
            != new.get("allowLan").filter(non_default_lan)
        || PROXY_LISTENER_PORT_FIELDS
            .iter()
            .any(|key| old.get(*key) != new.get(*key))
        || (dashboard_enabled(old) != dashboard_enabled(new)
            && !api_handoff::only_dashboard_preference_changed(old, new))
        || (tun_may_be_active
            && structural_tun_change(old.get("tunConfig"), new.get("tunConfig"), platform))
        || super::dns_takeover::host_dns_takeover_changed(platform, old, new)
}

#[cfg(test)]
fn structural_tun_change(old: Option<&Value>, new: Option<&Value>, platform: Platform) -> bool {
    if old == new {
        return false;
    }
    let effective = |tun: Option<&Value>| {
        let mut config = serde_json::json!({ "tunConfig": tun });
        polaris_config_engine::user_config::effective_view::ensure_effective_tun_config(
            &mut config,
        );
        if let Some(tun) = config["tunConfig"]
            .as_object_mut()
            .filter(|_| !emits_tun_strict_route(platform))
        {
            tun.remove("strictRoute");
        }
        config["tunConfig"].take()
    };
    effective(old) != effective(new)
}

#[cfg(test)]
mod tests;

impl ProxyRuntime {
    /// Read the authenticated running Core without launching an inventory process.
    pub(crate) async fn diagnostic_runtime(
        &self,
        report: &mut DiagnosticReportSource,
    ) -> Result<(), RuntimeOmission> {
        if !report.runtime.proxy_running {
            return Err(RuntimeOmission::NotRunning);
        }
        let generation = self.core_generation();
        let client = self.runtime_management_client(generation).await.ok();
        let receipt = match client {
            Some(client) => client.get_runtime_capabilities().await.ok(),
            None => None,
        };
        self.read_diagnostic_receipt(generation, receipt.as_ref(), report)
    }

    fn read_diagnostic_receipt(
        &self,
        generation: u64,
        receipt: Option<&daemon::RuntimeCapabilities>,
        report: &mut DiagnosticReportSource,
    ) -> Result<(), RuntimeOmission> {
        let _publication = self.gate.lock_generation_publication();
        if self.gate.is_busy()
            || self.core_generation() != generation
            || !self.ready_main.read().is_ok_and(|ready| {
                ready
                    .as_ref()
                    .is_some_and(|r| r.generation == generation && r.is_committed())
            })
        {
            return Err(RuntimeOmission::Transition);
        }
        report.runtime.generation = Some(generation);
        if let Ok(state) = self.runtime_config_apply.lock() {
            if let Some(last) = state
                .last
                .as_ref()
                .filter(|r| r.runtime_generation == Some(generation))
            {
                report.runtime.last_apply = Some(match last.reasons.first() {
                    Some(reason) => format!("{} ({})", last.status, reason.code),
                    None => last.status.to_owned(),
                });
            }
        }
        let baseline = self
            .runtime_config_baseline
            .read()
            .map_err(|_| RuntimeOmission::NoReceipt)?;
        let baseline = baseline
            .as_ref()
            .filter(|b| b.generation == generation)
            .ok_or(RuntimeOmission::NoReceipt)?;
        let caps = receipt.ok_or(RuntimeOmission::NoReceipt)?;
        if !runtime_pairing_matches(&baseline.pairing, caps) {
            return Err(RuntimeOmission::Mismatch);
        }
        if let Ok(doc) = crate::runtime::tls_fingerprints::Capabilities::parse(
            &caps.tls_fingerprint_capabilities_json,
        ) {
            if !doc.core_version.is_empty()
                && doc
                    .core_version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
            {
                report.app.core_version = doc.core_version;
            }
        }
        report.runtime.applied_revision = caps.active.as_ref().map(|a| a.applied_revision);
        if !identity_equal(caps.active.as_ref(), baseline.observed_active.as_ref()) {
            return Err(RuntimeOmission::Mismatch);
        }
        report.singbox_config =
            serde_json::to_value(&baseline.generated).map_err(|_| RuntimeOmission::NoReceipt)?;
        report.running_secret_keys = baseline.diagnostic_secret_keys.clone();
        Ok(())
    }

    #[cfg(desktop)]
    pub(super) fn runtime_pairing_for_capability(&self, generation: u64) -> Option<RuntimePairing> {
        self.runtime_config_baseline
            .read()
            .ok()?
            .as_ref()
            .filter(|b| b.generation == generation)
            .map(|b| b.pairing.clone())
    }
}

#[cfg(feature = "native-production-verification")]
impl ProxyRuntime {
    pub(super) fn restart_choice_for_native_verification(&self) -> RuntimeApplyResult {
        self.restart_choice_for_test()
    }
    pub(super) async fn apply_confirmed_for_native_verification(
        self: &Arc<Self>,
    ) -> (&'static str, Option<u64>) {
        let choice = self.restart_choice_for_native_verification();
        let result = match choice.restart_confirmation {
            Some(token) => self.apply_pending_transaction(Some(token)).await,
            None => choice,
        };
        (result.status, result.apply_id)
    }
}
