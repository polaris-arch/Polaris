//! 运行核 force-route 报告取材。只保存最终生成轮的脱敏审计与外化文件基线。

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::Ordering;
#[cfg(any(target_os = "android", target_os = "ios"))]
use std::sync::Arc;

use polaris_config_engine::builder::endpoint_routes::{
    resolve_mesh_route_snapshot, ForceRouteLeg, MeshRouteCandidate, MeshRouteConfigSource,
    MeshRouteEmissionCandidate, MeshRouteFileSnapshot, MeshRouteLoadEvidence, MeshRouteScope,
    MeshRouteSnapshot, MeshRouteSource, MeshRouteUnknownReason, SourcedCidr,
    MAX_MESH_ROUTE_REPORT_CANDIDATES, MAX_MESH_ROUTE_REPORT_CIDRS,
    MAX_MESH_ROUTE_REPORT_EVIDENCE_BYTES,
};
use polaris_config_engine::builder::InvalidNode;
use polaris_config_engine::singbox::{OneOrMany, SingBoxConfig};
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::cidr::normalize_cidr;
use polaris_config_engine::user_config::server_config::is_mesh_node;
use polaris_singbox_grpc::daemon::{RuleSetStatusResponse, RuntimeIdentity};
use polaris_singbox_grpc::SingBoxApiClient;
#[cfg(target_os = "macos")]
use polaris_singbox_grpc::{tonic::Code, ClientError, RuntimeConfigError};

use crate::commands::config::{MeshRouteConfigBinding, SavedMeshRouteReport};
use serde_json::Value;

use super::lifecycle::now_ms;
use super::ProxyRuntime;

const MAX_RULE_FILE_BYTES: usize = super::tailnet_rules::MAX_TAILNET_RULE_BYTES;
const MAX_TOTAL_RULE_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CORE_CONFIG_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct MeshRouteRunEvidence {
    pub(super) config_binding: MeshRouteConfigBinding,
    pub(super) candidates: Vec<MeshRouteEmissionCandidate>,
    pub(super) total_candidate_count: usize,
    pub(super) diagnostics_limited: bool,
    pub(super) file_baselines: BTreeMap<String, String>,
    pub(super) core_config_path: Option<String>,
    pub(super) core_config_sha256: Option<String>,
    pub(super) write_epoch: u64,
    pub(super) config_generation: Option<u64>,
    pub(super) tailnet_token: Option<u64>,
    pub(super) run_generation: u64,
    pub(super) ready_at_ms: Option<u64>,
    pub(super) load_evidence: MeshRouteLoadEvidence,
    pub(super) eligible_for_ack: bool,
    pub(super) dns_owner_server_id: Option<String>,
    pub(super) preceding_exceptions: Vec<String>,
}

#[cfg(any(target_os = "android", target_os = "ios", test))]
impl MeshRouteRunEvidence {
    fn has_submitted_rule_sources(&self) -> bool {
        self.core_config_path.is_none()
            && self.core_config_sha256.is_some()
            && !self.diagnostics_limited
            && !self.file_baselines.is_empty()
    }

    pub(super) fn needs_submitted_rule_ack(&self, epoch: u64) -> bool {
        self.has_submitted_rule_sources()
            && (self.write_epoch != epoch
                || (self.eligible_for_ack && self.load_evidence == MeshRouteLoadEvidence::Unknown))
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(super) type MeshRouteSourceRefresh = ((u64, u64), std::sync::Weak<tokio::sync::OnceCell<()>>);

fn read_bounded(path: &str, limit: usize) -> Result<String, MeshRouteUnknownReason> {
    let file = std::fs::File::open(path).map_err(|_| MeshRouteUnknownReason::FileReadFailed)?;
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| MeshRouteUnknownReason::FileReadFailed)?;
    if bytes.len() > limit {
        return Err(MeshRouteUnknownReason::ResourceLimitExceeded);
    }
    String::from_utf8(bytes).map_err(|_| MeshRouteUnknownReason::FileParseFailed)
}

fn parse_cidrs(content: &str) -> Result<Vec<String>, MeshRouteUnknownReason> {
    let value: serde_json::Value =
        serde_json::from_str(content).map_err(|_| MeshRouteUnknownReason::FileParseFailed)?;
    let root = value
        .as_object()
        .ok_or(MeshRouteUnknownReason::FileParseFailed)?;
    if root.len() != 2 || root.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
        return Err(MeshRouteUnknownReason::FileParseFailed);
    }
    let rules = value
        .get("rules")
        .and_then(serde_json::Value::as_array)
        .ok_or(MeshRouteUnknownReason::FileParseFailed)?;
    let mut cidrs = Vec::new();
    for rule in rules {
        let object = rule
            .as_object()
            .ok_or(MeshRouteUnknownReason::FileParseFailed)?;
        if object.len() != 1 {
            return Err(MeshRouteUnknownReason::FileParseFailed);
        }
        let values = rule
            .get("ip_cidr")
            .and_then(serde_json::Value::as_array)
            .ok_or(MeshRouteUnknownReason::FileParseFailed)?;
        for value in values {
            let text = value
                .as_str()
                .ok_or(MeshRouteUnknownReason::FileParseFailed)?;
            if text.len() > MAX_MESH_ROUTE_REPORT_EVIDENCE_BYTES
                || cidrs.len() >= MAX_MESH_ROUTE_REPORT_CIDRS
            {
                return Err(MeshRouteUnknownReason::ResourceLimitExceeded);
            }
            cidrs.push(text.to_owned());
        }
    }
    Ok(cidrs)
}

fn source_for_file_cidr(
    configured: &BTreeSet<String>,
    observed: &BTreeSet<String>,
    has_observed_hosts: bool,
    cidr: &str,
) -> MeshRouteSource {
    let Some(normalized) = normalize_cidr(cidr) else {
        return MeshRouteSource::Retained;
    };
    if configured.contains(&normalized) {
        MeshRouteSource::Declared
    } else if observed.contains(&normalized) {
        MeshRouteSource::Observed
    } else if !has_observed_hosts
        && matches!(normalized.as_str(), "100.64.0.0/10" | "fd7a:115c:a1e0::/48")
    {
        MeshRouteSource::Bootstrap
    } else {
        MeshRouteSource::Retained
    }
}

fn source_sets(candidate: &MeshRouteCandidate) -> (BTreeSet<String>, BTreeSet<String>) {
    (
        candidate
            .configured_cidrs
            .iter()
            .filter_map(|cidr| normalize_cidr(cidr))
            .collect(),
        candidate
            .observed_hosts
            .iter()
            .filter_map(|host| normalize_cidr(host))
            .collect(),
    )
}

fn rule_set_tag<'a>(config: &'a SingBoxConfig, path: &str) -> Option<&'a str> {
    let rules = config.route.as_ref()?.rule_set.as_ref()?;
    let mut matching = rules
        .iter()
        .filter(|rule| rule.path.as_deref() == Some(path));
    let rule = matching.next()?;
    matching.next().is_none().then_some(rule.tag.as_str())
}

fn mesh_rule_digests(
    files: &BTreeMap<String, String>,
    config: &SingBoxConfig,
) -> Option<BTreeMap<String, String>> {
    let mut expected = BTreeMap::new();
    for (path, content) in files {
        let tag = rule_set_tag(config, path)?.to_owned();
        if expected
            .insert(tag, polaris_updater::sha256_hex(content.as_bytes()))
            .is_some()
        {
            return None;
        }
    }
    Some(expected)
}

#[cfg(any(target_os = "android", target_os = "ios", test))]
pub(super) fn refreshed_mesh_rule_files(
    evidence: &MeshRouteRunEvidence,
) -> Option<BTreeMap<String, String>> {
    let mut remaining = MAX_TOTAL_RULE_FILE_BYTES;
    let mut files = BTreeMap::new();
    for path in evidence
        .candidates
        .iter()
        .filter_map(|entry| entry.external_path.as_ref())
    {
        if let std::collections::btree_map::Entry::Vacant(entry) = files.entry(path.clone()) {
            let content = read_bounded(path, remaining.min(MAX_RULE_FILE_BYTES)).ok()?;
            parse_cidrs(&content).ok()?;
            remaining -= content.len();
            entry.insert(content);
        }
    }
    (!files.is_empty()).then_some(files)
}

pub(super) fn submitted_mesh_rule_ack(
    expected: &BTreeMap<String, String>,
    status: &RuleSetStatusResponse,
    applied_revision: u64,
) -> bool {
    use super::startup::{rule_content_ack_response, RuleContentAck};
    match rule_content_ack_response(expected, status, status.instance_started_at_unix_nano, true) {
        Some(RuleContentAck::Watching(_)) => true,
        Some(RuleContentAck::ManagedSource { revision, .. }) => revision == applied_revision,
        None => false,
    }
}

fn actual_rule_present(config: &SingBoxConfig, emitted: &MeshRouteEmissionCandidate) -> bool {
    if !config.endpoints.as_ref().is_some_and(|endpoints| {
        endpoints
            .iter()
            .any(|item| item.tag == emitted.candidate.tag)
    }) {
        return false;
    }
    let Some(route) = config.route.as_ref() else {
        return false;
    };
    let candidate = &emitted.candidate;
    match candidate.leg {
        ForceRouteLeg::Inline if emitted.emitted_inline.is_empty() => true,
        ForceRouteLeg::Inline => route.rules.iter().any(|rule| {
            rule.outbound.as_deref() == Some(candidate.tag.as_str())
                && rule.ip_cidr.as_deref() == Some(emitted.emitted_inline.as_slice())
        }),
        ForceRouteLeg::PreferredBy => route.rules.iter().any(|rule| {
            rule.outbound.as_deref() == Some(candidate.tag.as_str())
                && rule.preferred_by.as_deref() == Some(std::slice::from_ref(&candidate.tag))
        }),
        ForceRouteLeg::ExternalRuleSet => {
            let Some(path) = emitted.external_path.as_deref() else {
                return false;
            };
            let Some(rule_set_tag) = rule_set_tag(config, path) else {
                return false;
            };
            route.rules.iter().any(|rule| {
                rule.outbound.as_deref() == Some(candidate.tag.as_str())
                    && matches!(&rule.rule_set, Some(OneOrMany::One(tag)) if tag == rule_set_tag)
            })
        }
    }
}

impl ProxyRuntime {
    /// 最终 gate 产物确定后、spawn 前冻结；只读诊断失败不妨碍原代理启动。
    #[allow(
        clippy::too_many_arguments,
        reason = "preserve each final gate artifact and startup identity as an explicit input"
    )]
    pub(super) fn prepare_mesh_route_run(
        &self,
        mut candidates: Vec<MeshRouteEmissionCandidate>,
        total_candidate_count: usize,
        diagnostics_limited: bool,
        dns_owner_server_id: Option<String>,
        invalid_nodes: &[InvalidNode],
        original_config: &UserConfig,
        source_config: &Value,
        core_config: &SingBoxConfig,
        core_config_path: Option<&Path>,
        core_config_json: &str,
        run_generation: u64,
    ) -> MeshRouteRunEvidence {
        let mut limited = diagnostics_limited;
        let generated_ids: BTreeSet<&str> = candidates
            .iter()
            .map(|item| item.candidate.server_id.as_str())
            .collect();
        let failed_ids: BTreeSet<&str> = invalid_nodes
            .iter()
            .filter(|invalid| {
                original_config
                    .servers
                    .iter()
                    .any(|server| server.id == invalid.id && is_mesh_node(server))
            })
            .map(|invalid| invalid.id.as_str())
            .collect();
        let total_candidate_count =
            total_candidate_count.saturating_add(failed_ids.difference(&generated_ids).count());
        for invalid in invalid_nodes {
            if candidates
                .iter()
                .any(|item| item.candidate.server_id == invalid.id)
            {
                continue;
            }
            if !original_config
                .servers
                .iter()
                .any(|server| server.id == invalid.id && is_mesh_node(server))
            {
                continue;
            }
            if candidates.len() >= MAX_MESH_ROUTE_REPORT_CANDIDATES
                || invalid.id.len() > MAX_MESH_ROUTE_REPORT_EVIDENCE_BYTES
                || invalid.tag.len() > MAX_MESH_ROUTE_REPORT_EVIDENCE_BYTES
                || invalid.reason.len() > MAX_MESH_ROUTE_REPORT_EVIDENCE_BYTES
            {
                limited = true;
                break;
            }
            candidates.push(MeshRouteEmissionCandidate {
                candidate: MeshRouteCandidate {
                    server_id: invalid.id.clone(),
                    tag: invalid.tag.clone(),
                    leg: ForceRouteLeg::Inline,
                    generated: false,
                    generation_reason: Some(invalid.reason.into()),
                    engaged_reason: "generationFailed".into(),
                    configured_cidrs: Vec::new(),
                    observed_hosts: Vec::new(),
                    referenced_file: None,
                    match_cidrs: None,
                    unknown_reasons: vec![MeshRouteUnknownReason::GenerationFailed],
                },
                external_path: None,
                emitted_inline: Vec::new(),
            });
        }
        if candidates.len() > MAX_MESH_ROUTE_REPORT_CANDIDATES {
            limited = true;
        }
        let mut preceding_exceptions = Vec::new();
        if original_config
            .ordered_traffic_rules()
            .iter()
            .any(|rule| rule.enabled)
        {
            preceding_exceptions.push("customRuleMayOverride".into());
        }
        if original_config.app_rules.iter().any(|rule| rule.enabled) {
            preceding_exceptions.push("appRuleMayOverride".into());
        }
        let epoch_before = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        let config_matches = if core_config_json.len() <= MAX_CORE_CONFIG_BYTES {
            match core_config_path {
                Some(path) => read_bounded(&path.to_string_lossy(), MAX_CORE_CONFIG_BYTES)
                    .ok()
                    .map(|content| content == core_config_json),
                None => Some(true),
            }
        } else {
            limited = true;
            None
        };
        let core_config_sha256 = (config_matches == Some(true))
            .then(|| polaris_updater::verify::sha256_hex(core_config_json.as_bytes()));
        let mut file_baselines = BTreeMap::new();
        let mut remaining_file_bytes = MAX_TOTAL_RULE_FILE_BYTES;
        let mut load_evidence = MeshRouteLoadEvidence::Unknown;
        let mut eligible_for_ack = !limited && core_config_sha256.is_some();
        if config_matches == Some(false) {
            load_evidence = MeshRouteLoadEvidence::FileWrittenUnacknowledged;
        }
        if !limited {
            for emitted in &mut candidates {
                if !actual_rule_present(core_config, emitted) {
                    eligible_for_ack = false;
                    emitted.candidate.match_cidrs = None;
                    emitted
                        .candidate
                        .unknown_reasons
                        .push(MeshRouteUnknownReason::RunningArtifactUnavailable);
                    continue;
                }
                let Some(path) = emitted.external_path.as_deref() else {
                    continue;
                };
                let limit = remaining_file_bytes.min(MAX_RULE_FILE_BYTES);
                match read_bounded(path, limit).and_then(|content| {
                    let cidrs = parse_cidrs(&content)?;
                    Ok((content, cidrs))
                }) {
                    Ok((content, cidrs)) => {
                        remaining_file_bytes -= content.len();
                        let mut actual = emitted.candidate.clone();
                        actual.observed_hosts = self
                            .fresh_tailnet_snapshot(run_generation)
                            .get(&actual.server_id)
                            .into_iter()
                            .flatten()
                            .filter_map(|host| {
                                polaris_config_engine::builder::helpers::host_to_exclude_cidr(host)
                            })
                            .collect();
                        let (configured, observed) = source_sets(&actual);
                        emitted.candidate.referenced_file = Some(MeshRouteFileSnapshot {
                            cidrs: Some(cidrs.clone()),
                            read_error: None,
                            sampled_at_ms: Some(now_ms()),
                        });
                        emitted.candidate.match_cidrs = Some(
                            cidrs
                                .iter()
                                .map(|cidr| SourcedCidr {
                                    cidr: cidr.clone(),
                                    source: source_for_file_cidr(
                                        &configured,
                                        &observed,
                                        !actual.observed_hosts.is_empty(),
                                        cidr,
                                    ),
                                })
                                .collect(),
                        );
                        file_baselines.insert(path.to_owned(), content);
                    }
                    Err(reason) => {
                        eligible_for_ack = false;
                        emitted.candidate.referenced_file = Some(MeshRouteFileSnapshot {
                            cidrs: None,
                            read_error: Some(format!("{reason:?}")),
                            sampled_at_ms: Some(now_ms()),
                        });
                        emitted.candidate.match_cidrs = None;
                        emitted.candidate.unknown_reasons.push(reason);
                    }
                }
            }
        } else {
            candidates.clear();
        }
        let epoch_after = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        if epoch_before != epoch_after || !epoch_after.is_multiple_of(2) {
            load_evidence = MeshRouteLoadEvidence::FileWrittenUnacknowledged;
        }
        MeshRouteRunEvidence {
            config_binding: MeshRouteConfigBinding::new(source_config),
            candidates,
            total_candidate_count,
            diagnostics_limited: limited,
            file_baselines,
            core_config_path: core_config_path.map(|path| path.to_string_lossy().into_owned()),
            core_config_sha256,
            write_epoch: epoch_after,
            config_generation: None,
            tailnet_token: None,
            run_generation,
            ready_at_ms: None,
            load_evidence,
            eligible_for_ack,
            dns_owner_server_id,
            preceding_exceptions,
        }
    }

    /// A pending mobile start submits bytes to the native owner. Its disk image
    /// is a restart source, so only the paired graph and its rule loads count.
    pub(super) async fn confirm_submitted_mesh_route_start(
        &self,
        evidence: &MeshRouteRunEvidence,
        config: &SingBoxConfig,
        control: &SingBoxApiClient,
        active: Option<&RuntimeIdentity>,
        deadline: std::time::Instant,
    ) -> bool {
        if evidence.core_config_path.is_some() || !evidence.eligible_for_ack {
            return false;
        }
        let Some(active) = active else {
            return false;
        };
        let current = || {
            self.gate.generation() == evidence.run_generation && control.captured_transport_live()
        };
        if !current() {
            return false;
        }
        if evidence.file_baselines.is_empty() {
            return true;
        }
        let Some(expected) = mesh_rule_digests(&evidence.file_baselines, config) else {
            return false;
        };
        tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async {
            let tags = expected.keys().cloned().collect();
            let Ok(status) = control.get_rule_set_status(tags).await else {
                return false;
            };
            submitted_mesh_rule_ack(&expected, &status, active.applied_revision)
                && control
                    .get_runtime_capabilities()
                    .await
                    .is_ok_and(|caps| caps.active.as_ref() == Some(active))
                && current()
        })
        .await
        .unwrap_or(false)
    }

    /// ready 与同一运行代对账后认领；写代或文件改变则保留磁盘诊断但不授 applied。
    pub(super) fn publish_mesh_route_run(
        &self,
        mut evidence: MeshRouteRunEvidence,
        ready_at_ms: u64,
        submitted_confirmed: bool,
    ) {
        evidence.tailnet_token = self
            .tailnet_context()
            .filter(|context| context.generation == evidence.run_generation && !context.suspended)
            .map(|context| context.token);
        let routes_limited = self.tailnet_routes_limited();
        let epoch = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        let core_config_matches = evidence
            .core_config_sha256
            .as_ref()
            .is_some_and(|expected| match evidence.core_config_path.as_deref() {
                Some(path) => read_bounded(path, MAX_CORE_CONFIG_BYTES).is_ok_and(|content| {
                    polaris_updater::sha256_hex(content.as_bytes()) == *expected
                }),
                None => submitted_confirmed,
            });
        let files_match = evidence.file_baselines.iter().all(|(path, baseline)| {
            read_bounded(path, MAX_RULE_FILE_BYTES).as_deref() == Ok(baseline.as_str())
        });
        let epoch_after = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        if !routes_limited
            && evidence.eligible_for_ack
            && self.gate.generation() == evidence.run_generation
            && epoch == epoch_after
            && epoch == evidence.write_epoch
            && epoch.is_multiple_of(2)
            && evidence.load_evidence == MeshRouteLoadEvidence::Unknown
            && core_config_matches
            && files_match
        {
            evidence.load_evidence = MeshRouteLoadEvidence::StartupReady;
        } else if epoch != epoch_after
            || epoch != evidence.write_epoch
            || !epoch.is_multiple_of(2)
            || (evidence.core_config_path.is_some()
                && evidence.core_config_sha256.is_some()
                && !core_config_matches)
            || !files_match
        {
            evidence.load_evidence = MeshRouteLoadEvidence::FileWrittenUnacknowledged;
        }
        if routes_limited {
            evidence.load_evidence = MeshRouteLoadEvidence::Unknown;
            evidence.eligible_for_ack = false;
        }
        evidence.ready_at_ms = Some(ready_at_ms);
        evidence.config_generation = self.coex.accepted_config_generation();
        if let Ok(mut slot) = self.mesh_route_run.write() {
            if self.gate.generation() != evidence.run_generation {
                return;
            }
            *slot = Some(evidence);
        }
    }

    /// Called by a refused current writer while publication still excludes a
    /// generation change, after releasing the inner gate. Recovery may clear
    /// `limited`, but only a new real receipt may regrant ACK. Never make correctness depend on a poll.
    /// This acquires no state/config/gate lock and cannot revoke a different run.
    pub(super) fn invalidate_tailnet_route_ack(&self, generation: u64, token: Option<u64>) -> bool {
        if let Ok(mut slot) = self.mesh_route_run.write() {
            if let Some(current) = slot
                .as_mut()
                .filter(|run| run.run_generation == generation && run.tailnet_token == token)
            {
                let epoch = self.tailnet_file_write_epoch.load(Ordering::SeqCst) & !1;
                let revoked = current.eligible_for_ack
                    || current.load_evidence == MeshRouteLoadEvidence::FileWrittenUnacknowledged
                    || current.write_epoch != epoch;
                current.load_evidence = MeshRouteLoadEvidence::Unknown;
                current.eligible_for_ack = false;
                current.write_epoch = epoch;
                return revoked;
            }
        }
        false
    }

    /// Caller has validated Plan/Apply identity and candidate digest. Recheck local
    /// source baselines without pretending the startup file was rewritten.
    pub(super) fn publish_mesh_route_runtime_receipt(&self, evidence: MeshRouteRunEvidence) {
        self.publish_mesh_route_runtime_receipt_if(evidence, || true);
    }

    fn publish_mesh_route_runtime_receipt_if(
        &self,
        mut evidence: MeshRouteRunEvidence,
        current: impl FnOnce() -> bool,
    ) {
        let _publication = self.gate.lock_generation_publication();
        if self
            .tailnet_context()
            .filter(|context| context.generation == evidence.run_generation && !context.suspended)
            .map(|context| context.token)
            != evidence.tailnet_token
        {
            return;
        }
        let epoch = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        let routes_limited = self.tailnet_routes_limited();
        let stable = !routes_limited
            && evidence.eligible_for_ack
            && epoch == evidence.write_epoch
            && epoch.is_multiple_of(2)
            && evidence.file_baselines.iter().all(|(path, baseline)| {
                read_bounded(path, MAX_RULE_FILE_BYTES).as_deref() == Ok(baseline.as_str())
            });
        evidence.load_evidence = if routes_limited {
            evidence.eligible_for_ack = false;
            MeshRouteLoadEvidence::Unknown
        } else if stable {
            MeshRouteLoadEvidence::RuntimeCommitted
        } else {
            MeshRouteLoadEvidence::FileWrittenUnacknowledged
        };
        evidence.ready_at_ms = self.status().start_time;
        if !current() {
            return;
        }
        evidence.config_generation = self.coex.accepted_config_generation();
        if let Ok(mut slot) = self.mesh_route_run.write() {
            if self.gate.generation() == evidence.run_generation {
                *slot = Some(evidence);
            }
        }
    }

    #[cfg(any(target_os = "android", target_os = "ios", test))]
    pub(super) fn mesh_route_source_revision(&self, status: &super::ProxyStatus) -> Option<u64> {
        if !status.running || status.starting || status.start_time.is_none() {
            return None;
        }
        let epoch = self.tailnet_file_write_epoch.load(Ordering::SeqCst) & !1;
        let slot = self.mesh_route_run.read().ok()?;
        let evidence = slot.as_ref()?;
        (evidence.run_generation == status.main_generation
            && evidence.ready_at_ms == status.start_time
            && evidence.has_submitted_rule_sources()
            && (evidence.write_epoch != epoch
                || evidence.eligible_for_ack
                || evidence.load_evidence == MeshRouteLoadEvidence::FileWrittenUnacknowledged))
            .then_some(epoch)
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub(crate) async fn refresh_mesh_route_sources(self: &Arc<Self>) {
        let status = self.status();
        let Some(write_epoch) = status.mesh_route_source_revision else {
            return;
        };
        let Some(config_generation) = self.coex.accepted_config_generation() else {
            return;
        };
        let evidence = self.mesh_route_run.read().ok().and_then(|slot| {
            slot.as_ref()
                .filter(|evidence| {
                    evidence.run_generation == status.main_generation
                        && evidence.ready_at_ms == status.start_time
                        && evidence.config_generation == Some(config_generation)
                        && evidence.needs_submitted_rule_ack(write_epoch)
                })
                .cloned()
        });
        let Some(evidence) = evidence else {
            return;
        };
        let key = (status.main_generation, write_epoch);
        let check = {
            let Ok(mut active) = self.mesh_route_source_refresh.lock() else {
                return;
            };
            if let Some(check) = active
                .as_ref()
                .filter(|(held, _)| *held == key)
                .and_then(|(_, check)| check.upgrade())
            {
                check
            } else {
                let check = Arc::new(tokio::sync::OnceCell::new());
                *active = Some((key, Arc::downgrade(&check)));
                check
            }
        };
        // A failed batch lives only while its callers are waiting. An actual
        // later request can check the same source again after Core catches up.
        check.get_or_init(|| async {
            if let Some(lease) = self.runtime_api_relay_borrow() {
                tokio::select! {
                    biased;
                    () = lease.cancelled() => {},
                    _ = tokio::time::timeout(super::startup::RULE_CONTENT_ACK_TIMEOUT,
                        self.confirm_mesh_route_sources(evidence, write_epoch, config_generation)) => {},
                }
            }
        }).await;
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    async fn confirm_mesh_route_sources(
        self: &Arc<Self>,
        mut evidence: MeshRouteRunEvidence,
        write_epoch: u64,
        config_generation: u64,
    ) {
        use super::startup::{wait_rule_content_ack, RuleContentAck};
        let generation = evidence.run_generation;
        let Some(context) = self
            .tailnet_context()
            .filter(|context| context.generation == generation && !context.suspended)
        else {
            return;
        };
        let client = match self.runtime_management_client(generation).await {
            Ok(client) => client,
            Err(()) => return,
        };
        let current = || {
            client.captured_transport_live()
                && self.gate.generation() == generation
                && self.tailnet_file_write_epoch.load(Ordering::SeqCst) == write_epoch
                && self.coex.accepted_config_generation() == Some(config_generation)
                && self.tailnet_routes.lock().is_ok_and(|state| {
                    !state.limited
                        && state.active.as_ref().is_some_and(|active| {
                            !active.suspended && active.token == context.token
                        })
                })
        };
        if !current() {
            return;
        }
        let source_changed = evidence.write_epoch != write_epoch;
        let files = if source_changed {
            let Some(files) = refreshed_mesh_rule_files(&evidence) else {
                return;
            };
            files
        } else {
            std::mem::take(&mut evidence.file_baselines)
        };
        let Some((expected, accepted)) =
            self.runtime_config_baseline.read().ok().and_then(|slot| {
                let baseline = slot
                    .as_ref()
                    .filter(|baseline| baseline.generation == generation)?;
                let config = &baseline.generated;
                evidence
                    .candidates
                    .iter()
                    .all(|entry| actual_rule_present(config, entry))
                    .then_some(())?;
                Some((
                    mesh_rule_digests(&files, config)?,
                    baseline.observed_active.clone()?,
                ))
            })
        else {
            return;
        };
        let Some(ack) = wait_rule_content_ack(
            &expected,
            None,
            true,
            |tags| client.get_rule_set_status(tags),
            current,
        )
        .await
        else {
            return;
        };
        if source_changed && !matches!(ack, RuleContentAck::ManagedSource { .. }) {
            return;
        }
        let Some(active) = client
            .get_runtime_capabilities()
            .await
            .ok()
            .and_then(|caps| caps.active)
            .filter(|active| RuleContentAck::matches_route_graph(Some(ack), &accepted, active))
        else {
            return;
        };
        if !current() {
            return;
        }
        if matches!(ack, RuleContentAck::ManagedSource { .. }) {
            self.reconsider_mobile_tailnet_sources(generation, &client, &active, ack, &expected);
        }
        let old_epoch = evidence.write_epoch;
        let old_ready = evidence.ready_at_ms;
        let config_binding = evidence.config_binding.clone();
        evidence.file_baselines = files;
        evidence.tailnet_token = Some(context.token);
        evidence.write_epoch = write_epoch;
        evidence.eligible_for_ack = true;
        self.publish_mesh_route_runtime_receipt_if(evidence, || {
            current()
                && self.mesh_route_run.read().is_ok_and(|slot| {
                    slot.as_ref().is_some_and(|latest| {
                        latest.write_epoch == old_epoch
                            && latest.ready_at_ms == old_ready
                            && latest.config_binding == config_binding
                            && latest.needs_submitted_rule_ack(write_epoch)
                    })
                })
        });
    }

    /// A report may have cloned StartupReady before another reader revoked it.
    /// Only the current claim for the same startup can authorize Applied.
    pub(super) fn reconcile_mesh_route_report_ack(
        &self,
        evidence: &MeshRouteRunEvidence,
        snapshot: &mut MeshRouteSnapshot,
    ) {
        if !matches!(
            snapshot.load_evidence,
            MeshRouteLoadEvidence::StartupReady | MeshRouteLoadEvidence::RuntimeCommitted
        ) {
            return;
        }
        let current = self.mesh_route_run.read().ok().and_then(|slot| {
            slot.as_ref().and_then(|current| {
                (current.run_generation == evidence.run_generation
                    && current.ready_at_ms == evidence.ready_at_ms
                    && current.config_binding == evidence.config_binding
                    && current.core_config_path == evidence.core_config_path
                    && current.core_config_sha256 == evidence.core_config_sha256
                    && current.file_baselines == evidence.file_baselines
                    && current.write_epoch == evidence.write_epoch)
                    .then_some(current.load_evidence)
            })
        });
        match current {
            Some(MeshRouteLoadEvidence::StartupReady | MeshRouteLoadEvidence::RuntimeCommitted) => {
            }
            Some(revoked) => {
                snapshot.load_evidence = revoked;
                snapshot.scope = MeshRouteScope::PersistedUnknown;
            }
            None => {
                snapshot.load_evidence = MeshRouteLoadEvidence::Unknown;
                snapshot.scope = MeshRouteScope::PersistedUnknown;
                snapshot.snapshot_stale = true;
            }
        }
    }

    /// Attribute the report to its own generation input, including after an in-place commit.
    pub(crate) fn mesh_route_report(&self, saved: Option<&Value>) -> SavedMeshRouteReport {
        let status = self.status();
        let evidence = self
            .mesh_route_run
            .read()
            .ok()
            .and_then(|slot| slot.clone());
        let mut snapshot = MeshRouteSnapshot {
            scope: MeshRouteScope::PersistedUnknown,
            config_source: MeshRouteConfigSource::Persisted,
            config_version: None,
            run_generation: None,
            sampled_at_ms: now_ms(),
            load_evidence: MeshRouteLoadEvidence::Unknown,
            snapshot_stale: false,
            dns_owner_server_id: None,
            preceding_exceptions: Vec::new(),
            candidates: Vec::new(),
        };
        let Some(mut evidence) = evidence else {
            return SavedMeshRouteReport {
                report: resolve_mesh_route_snapshot(snapshot),
                matching_saved_config_version: None,
            };
        };
        snapshot.config_source = MeshRouteConfigSource::Running;
        snapshot.config_version = Some(evidence.config_binding.version.clone());
        snapshot.run_generation = Some(evidence.run_generation);
        snapshot.dns_owner_server_id = evidence.dns_owner_server_id.take();
        snapshot.preceding_exceptions = std::mem::take(&mut evidence.preceding_exceptions);
        snapshot.load_evidence = evidence.load_evidence;
        let before = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        let mut file_failed = false;
        let mut file_changed = false;
        let routes_limited = self.tailnet_routes_limited();
        let mut remaining_file_bytes = MAX_TOTAL_RULE_FILE_BYTES;
        let current_context = self
            .tailnet_context()
            .filter(|context| context.generation == evidence.run_generation && !context.suspended);
        let context_matches =
            current_context.as_ref().map(|context| context.token) == evidence.tailnet_token;
        let fresh = if context_matches {
            self.fresh_tailnet_snapshot(evidence.run_generation)
        } else {
            BTreeMap::new()
        };
        for item in &mut evidence.candidates {
            if routes_limited {
                item.candidate
                    .unknown_reasons
                    .push(MeshRouteUnknownReason::ResourceLimitExceeded);
            }
            // Candidate generation may have used weak/retained planning hosts.
            // Only admitted current-context hosts may be labelled Observed.
            item.candidate.observed_hosts = fresh
                .get(&item.candidate.server_id)
                .into_iter()
                .flatten()
                .filter_map(|host| {
                    polaris_config_engine::builder::helpers::host_to_exclude_cidr(host)
                })
                .collect();
            let Some(path) = item.external_path.as_deref() else {
                continue;
            };
            let limit = remaining_file_bytes.min(MAX_RULE_FILE_BYTES);
            match read_bounded(path, limit).and_then(|content| {
                let cidrs = parse_cidrs(&content)?;
                Ok((content, cidrs))
            }) {
                Ok((content, cidrs)) => {
                    remaining_file_bytes -= content.len();
                    let (configured, observed) = source_sets(&item.candidate);
                    if evidence.file_baselines.get(path) != Some(&content) {
                        file_changed = true;
                    }
                    item.candidate.referenced_file = Some(MeshRouteFileSnapshot {
                        cidrs: Some(cidrs.clone()),
                        read_error: None,
                        sampled_at_ms: Some(snapshot.sampled_at_ms),
                    });
                    item.candidate.match_cidrs = Some(
                        cidrs
                            .iter()
                            .map(|cidr| SourcedCidr {
                                cidr: cidr.clone(),
                                source: source_for_file_cidr(
                                    &configured,
                                    &observed,
                                    !item.candidate.observed_hosts.is_empty(),
                                    cidr,
                                ),
                            })
                            .collect(),
                    );
                }
                Err(reason) => {
                    file_failed = true;
                    item.candidate.referenced_file = Some(MeshRouteFileSnapshot {
                        cidrs: None,
                        read_error: Some(format!("{reason:?}")),
                        sampled_at_ms: Some(snapshot.sampled_at_ms),
                    });
                    item.candidate.match_cidrs = None;
                    item.candidate.unknown_reasons.push(reason);
                }
            }
        }
        snapshot.candidates = std::mem::take(&mut evidence.candidates)
            .into_iter()
            .map(|item| item.candidate)
            .collect();
        let after = self.tailnet_file_write_epoch.load(Ordering::SeqCst);
        let core_config_read = evidence.core_config_sha256.as_ref().map(|expected| {
            evidence
                .core_config_path
                .as_deref()
                .map_or(Ok(true), |path| {
                    read_bounded(path, MAX_CORE_CONFIG_BYTES)
                        .map(|content| polaris_updater::sha256_hex(content.as_bytes()) == *expected)
                })
        });
        let observed_invalidation = if routes_limited
            || file_failed
            || core_config_read.is_none()
            || core_config_read.as_ref().is_some_and(Result::is_err)
        {
            Some(MeshRouteLoadEvidence::Unknown)
        } else if !context_matches
            || file_changed
            || core_config_read == Some(Ok(false))
            || before != after
            || !before.is_multiple_of(2)
            || before != evidence.write_epoch
        {
            Some(MeshRouteLoadEvidence::FileWrittenUnacknowledged)
        } else {
            None
        };
        if let Some(invalidated) = observed_invalidation {
            snapshot.load_evidence = invalidated;
            // A later read of restored bytes is not a reload acknowledgement. Revoke the
            // stored ready claim for this exact run; never overwrite a newer startup.
            if let Ok(mut slot) = self.mesh_route_run.write() {
                if let Some(current) = slot.as_mut() {
                    if current.run_generation == evidence.run_generation
                        && current.ready_at_ms == evidence.ready_at_ms
                        && current.config_binding == evidence.config_binding
                        && current.core_config_path == evidence.core_config_path
                        && current.core_config_sha256 == evidence.core_config_sha256
                        && current.file_baselines == evidence.file_baselines
                        && current.write_epoch == evidence.write_epoch
                        && matches!(
                            current.load_evidence,
                            MeshRouteLoadEvidence::StartupReady
                                | MeshRouteLoadEvidence::RuntimeCommitted
                        )
                    {
                        current.load_evidence = invalidated;
                        current.eligible_for_ack = false;
                    }
                }
            }
        }
        self.reconcile_mesh_route_report_ack(&evidence, &mut snapshot);
        if status.running
            && !status.starting
            && status.start_time == evidence.ready_at_ms
            && matches!(
                snapshot.load_evidence,
                MeshRouteLoadEvidence::StartupReady | MeshRouteLoadEvidence::RuntimeCommitted
            )
        {
            snapshot.scope = MeshRouteScope::Applied;
        }
        if !status.running
            || status.starting
            || status.start_time != evidence.ready_at_ms
            || self.gate.generation() != evidence.run_generation
        {
            snapshot.snapshot_stale = true;
        }
        let mut report = resolve_mesh_route_snapshot(snapshot);
        let matching_saved_config_version = if report.snapshot.scope == MeshRouteScope::Applied
            && !report.snapshot.snapshot_stale
        {
            saved
                .map(MeshRouteConfigBinding::new)
                .filter(|saved| saved.route_digest == evidence.config_binding.route_digest)
                .map(|saved| saved.version)
        } else {
            None
        };
        report.total_candidate_count = evidence.total_candidate_count;
        if evidence.diagnostics_limited
            || report.total_candidate_count > report.snapshot.candidates.len()
        {
            report
                .unknown_reasons
                .push(MeshRouteUnknownReason::ResourceLimitExceeded);
        }
        SavedMeshRouteReport {
            report,
            matching_saved_config_version,
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
enum MacosScopedExitOwner {
    Core { pid: u32, supported: bool },
    Helper,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) struct ScopedExitAttempt {
    generation: u64,
    clear_required: bool,
    #[cfg(target_os = "macos")]
    owner: MacosScopedExitOwner,
}

impl ProxyRuntime {
    /// Route demand comes from running R intersected with the emitted graph.
    /// Saved D and configured-but-pruned endpoints cannot authorize OS routes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn emitted_exit_route_config(&self) -> Option<(UserConfig, Option<String>)> {
        if !self.core_running() {
            return None;
        }
        // Take R and its endpoint tags in publication lock order.
        let nodes = self.switch_snapshot.read().ok()?;
        let nodes = &nodes.as_ref()?.id_to_tag;
        let config = serde_json::from_value(self.current_config_snapshot()?).ok()?;
        Some(Self::project_scoped_exit_config(config, nodes))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn project_scoped_exit_config(
        mut config: UserConfig,
        nodes: &BTreeMap<String, String>,
    ) -> (UserConfig, Option<String>) {
        config
            .servers
            .retain(|server| nodes.contains_key(&server.id));
        // Only project the endpoint tag here. The applied TUN owns the address families.
        let tag = polaris_mesh::plan_mesh_exit_route(&config, false)
            .and_then(|plan| nodes.get(&plan.server_id).cloned());
        (config, tag)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn tun_carries_ipv6(config: &SingBoxConfig) -> bool {
        config.inbounds.iter().any(|inbound| {
            inbound.type_field == "tun"
                && inbound
                    .address
                    .as_ref()
                    .is_some_and(|addresses| addresses.iter().any(|address| address.contains(':')))
        })
    }

    /// Whether the scoped exit is confirmed or the platform does not need one.
    pub(super) async fn reconcile_emitted_exit_route(&self, generation: u64) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.reconcile_desktop_scoped_exit(generation).await
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = generation;
            true
        }
    }

    /// Recovering the selected TS exit needs a fresh probe. Ordinary retries only probe
    /// if they settle a pending route, since the original change deferred its probe.
    pub(super) async fn reconcile_emitted_exit_route_then_probe(
        &self,
        generation: u64,
        exit_recovered: bool,
    ) -> bool {
        let should_probe = exit_recovered || self.scoped_exit_pending(generation);
        if !self.reconcile_emitted_exit_route(generation).await {
            return false;
        }
        if !should_probe {
            return true;
        }
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() != generation
            || !self.status().running
            || self.scoped_exit_pending(generation)
        {
            return false;
        }
        if self.selected_ts_exit_block().is_none() {
            self.schedule_exit_ip_refresh(true);
        }
        true
    }

    pub(crate) fn scoped_exit_pending(&self, generation: u64) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            self.scoped_exit_unconfirmed
                .lock()
                .is_ok_and(|pending| *pending == Some(generation))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = generation;
            false
        }
    }

    /// The caller holds the generation publication fence for its committed graph.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn defer_scoped_exit_probe(&self, generation: u64) {
        *self
            .scoped_exit_unconfirmed
            .lock()
            .expect("scoped exit receipt lock poisoned") = Some(generation);
        if let Some(emitter) = self.error_emitter.get() {
            emitter.defer_exit_ip_refresh();
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn update_scoped_exit_pending(&self, generation: u64, confirmed: bool) -> Option<bool> {
        self.gate.with_current_generation(generation, |_| {
            let mut pending = self
                .scoped_exit_unconfirmed
                .lock()
                .expect("scoped exit receipt lock poisoned");
            let was_pending = *pending == Some(generation);
            let is_pending = !confirmed;
            *pending = is_pending.then_some(generation);
            was_pending != is_pending
        })
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn reconcile_desktop_scoped_exit(&self, generation: u64) -> bool {
        let mut attempted = self.scoped_exit.lock().await;
        let status = self.status();
        if !status.running || status.main_generation != generation {
            return false;
        }
        let result: Result<(), String> = async {
            #[cfg(target_os = "macos")]
            if let Some(old) = attempted.as_ref().filter(|old| old.generation != generation) {
                if !self.confirm_macos_exit_owner_retired(old).await {
                    return Err("previous Core scoped exit retirement unconfirmed".into());
                }
                if self.core_generation() != generation {
                    return Err("Core generation changed".into());
                }
                *attempted = None;
            }
            let current = attempted.as_ref().filter(|attempt| attempt.generation == generation);
            let clear_required = current.is_some_and(|attempt| attempt.clear_required);
            let Some((_config, tag)) = self.emitted_exit_route_config() else {
                // A missing emitted graph cannot authorize route removal.
                return if clear_required || self.scoped_exit_pending(generation) {
                    Err("emitted configuration unavailable".into())
                } else {
                    Ok(())
                };
            };
            let ipv6 = tag.is_some()
                && self.runtime_config_baseline.read().ok().is_some_and(|state| {
                    state.as_ref().is_some_and(|baseline| {
                        baseline.generation == generation && Self::tun_carries_ipv6(&baseline.generated)
                    })
                });
            #[cfg(target_os = "macos")]
            if current.is_some_and(|a| matches!(a.owner, MacosScopedExitOwner::Helper)) {
                return self
                    .reconcile_legacy_macos_scoped_exit(
                        attempted.as_mut().expect("legacy attempt"),
                        &_config,
                        ipv6,
                        status.pid,
                        tag.is_some(),
                    )
                    .await;
            }
            let tag = match tag {
                Some(tag) => tag,
                None if clear_required => String::new(),
                None => return Ok(()),
            };
            if !self.core_via_helper.load(Ordering::SeqCst) {
                return Err("managed Core unavailable".into());
            }
            let (control, lease) = self
                .managed_api_call(status.clash_api_port)?
                .ok_or("captured Core management channel unavailable")?;
            if self.core_generation() != generation {
                return Err("Core generation changed".into());
            }
            #[cfg(target_os = "macos")]
            if status.pid == 0 {
                return Err("managed Core PID unavailable".into());
            }
            #[cfg(target_os = "macos")]
            let supported = current.is_some_and(|a| {
                matches!(a.owner, MacosScopedExitOwner::Core { supported: true, .. })
            });
            // Retain cleanup custody if the RPC fails or its reply is lost.
            let attempt = attempted.insert(ScopedExitAttempt {
                generation,
                clear_required: true,
                #[cfg(target_os = "macos")]
                owner: MacosScopedExitOwner::Core { pid: status.pid, supported },
            });
            let clearing = tag.is_empty();
            let reply = control
                .as_ref()
                .clone()
                .retain_lifetime(lease)
                .set_tailscale_scoped_exit(tag, ipv6)
                .await;
            #[cfg(target_os = "macos")]
            if reply.is_ok()
                || matches!(&reply, Err(RuntimeConfigError::Call(ClientError::Status(status)))
                    if matches!(status.code(), Code::FailedPrecondition | Code::NotFound | Code::InvalidArgument))
            {
                // A method-specific result proves which side owns writes. A
                // transient transport failure does not establish capability.
                attempt.owner = MacosScopedExitOwner::Core { pid: status.pid, supported: true };
            }
            match reply {
                Ok(()) => {}
                #[cfg(target_os = "macos")]
                Err(RuntimeConfigError::Unsupported(_)) if !supported => {
                    if self.core_generation() != generation {
                        // The old Core explicitly made no write. No legacy
                        // operation is authorized after this generation lost ownership.
                        *attempted = None;
                        return Err("Core generation changed".into());
                    }
                    attempt.owner = MacosScopedExitOwner::Helper;
                    return self
                        .reconcile_legacy_macos_scoped_exit(
                            attempt,
                            &_config,
                            ipv6,
                            status.pid,
                            !clearing,
                        )
                        .await;
                }
                Err(error) => return Err(error.to_string()),
            }
            // On Linux, an empty-tag RPC alone cannot settle retired policy routes.
            #[cfg(target_os = "linux")]
            if clearing && !crate::runtime::mesh::verify_linux_exit_route_absent().await {
                return Err("scoped exit withdrawal not confirmed by the system".into());
            }
            attempt.clear_required = !clearing;
            Ok(())
        }
        .await;
        let Some(changed) = self.update_scoped_exit_pending(generation, result.is_ok()) else {
            return false;
        };
        drop(attempted);
        if let Err(error) = &result {
            log::warn!("TS scoped exit: {error}");
        }
        if changed {
            self.push_pending_changes();
        }
        result.is_ok()
    }

    #[cfg(target_os = "macos")]
    async fn reconcile_legacy_macos_scoped_exit(
        &self,
        attempt: &mut ScopedExitAttempt,
        config: &UserConfig,
        ipv6: bool,
        pid: u32,
        route_requested: bool,
    ) -> Result<(), String> {
        let generation = attempt.generation;
        attempt.clear_required |= route_requested;
        if self
            .mesh
            .exit_route_reconcile(config, ipv6, Some(pid), || {
                self.core_generation() == generation
            })
            .await
        {
            attempt.clear_required = route_requested;
            Ok(())
        } else {
            Err("legacy scoped exit route unconfirmed".into())
        }
    }

    #[cfg(target_os = "macos")]
    async fn confirm_macos_exit_owner_retired(&self, attempt: &ScopedExitAttempt) -> bool {
        match attempt.owner {
            MacosScopedExitOwner::Core { pid, .. } => {
                !attempt.clear_required
                    || crate::runtime::mesh::verify_macos_utun_retired(pid).await
            }
            MacosScopedExitOwner::Helper => self.mesh.exit_route_clear().await,
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) async fn confirm_macos_scoped_exit_stopped(&self, generation: u64) -> bool {
        // Signal and drain the legacy writer before waiting for the shared
        // lock. A legacy reconcile may already hold it while looking up utun.
        let helper_clean = self.mesh.exit_route_clear().await;
        let mut attempted = self.scoped_exit.lock().await;
        if self.core_generation() != generation || !helper_clean {
            return false;
        }
        if let Some(attempt) = attempted.as_ref() {
            if matches!(attempt.owner, MacosScopedExitOwner::Core { .. })
                && !self.confirm_macos_exit_owner_retired(attempt).await
            {
                return false;
            }
        }
        if self.core_generation() != generation {
            return false;
        }
        *attempted = None;
        true
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn confirm_linux_scoped_exit_stopped(&self, generation: u64) -> bool {
        let mut attempted = self.scoped_exit.lock().await;
        if self.core_generation() != generation {
            return false;
        }
        if attempted.is_none() {
            return true;
        }
        let clean = crate::runtime::mesh::verify_linux_exit_route_absent().await;
        if clean {
            *attempted = None;
        }
        clean
    }
}
