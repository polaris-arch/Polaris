//! P1 诊断：按已经生成的 force-route 顺序解释 mesh 层 CIDR 覆盖。
//! 输入由宿主拍快照；本模块不读配置、磁盘或运行状态，也不改变现有发射逻辑。

use super::{mesh_route_host_bits, ForceRouteLeg};
use crate::user_config::cidr::{cidr_contains, normalize_cidr, subtract_cidrs_bounded};

pub const MAX_MESH_ROUTE_REPORT_CANDIDATES: usize = 256;
pub const MAX_MESH_ROUTE_REPORT_EVIDENCE_BYTES: usize = 2048;
pub const MAX_MESH_ROUTE_REPORT_CIDRS: usize = 4096;
const MAX_REPORT_CIDRS: usize = MAX_MESH_ROUTE_REPORT_CIDRS;
const MAX_REPORT_WORK: usize = 262_144;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshRouteScope {
    Preview,
    Applied,
    PersistedUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshRouteConfigSource {
    Draft,
    Running,
    Persisted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshRouteLoadEvidence {
    StartupReady,
    RuntimeCommitted,
    FileWrittenUnacknowledged,
    LoadFailed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshRouteSource {
    Declared,
    Observed,
    Retained,
    Bootstrap,
    Opaque,
}

/// 供 UI 本地化的稳定机器码；原始 FS 错误只放在 readError 细节里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshRouteUnknownReason {
    OpaqueMatchSet,
    EarlierOpaqueMatchSet,
    InvalidCidr,
    InputLimitExceeded,
    ResourceLimitExceeded,
    SnapshotStale,
    FileReadFailed,
    FileParseFailed,
    FileLoadUnacknowledged,
    RunningArtifactUnavailable,
    GenerationFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcedCidr {
    pub cidr: String,
    pub source: MeshRouteSource,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshRouteFileSnapshot {
    /// None 表示读取失败或未读，不能解释成空文件。
    pub cidrs: Option<Vec<String>>,
    pub read_error: Option<String>,
    pub sampled_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshRouteCandidate {
    pub server_id: String,
    pub tag: String,
    pub leg: ForceRouteLeg,
    /// 构造失败的节点保留诊断，但绝不参与后续 first-match 争用。
    pub generated: bool,
    pub generation_reason: Option<String>,
    pub engaged_reason: String,
    pub configured_cidrs: Vec<String>,
    pub observed_hosts: Vec<String>,
    pub referenced_file: Option<MeshRouteFileSnapshot>,
    /// 宿主从本轮实际规则腿选出的唯一参与集；None 是未知，不能解释为空集。
    pub match_cidrs: Option<Vec<SourcedCidr>>,
    pub unknown_reasons: Vec<MeshRouteUnknownReason>,
}

/// 生成器块 0c 同轮交给宿主的窄审计；路径仅在本地进程内使用，不进入 wire。
#[derive(Debug, Clone)]
pub struct MeshRouteEmissionCandidate {
    pub candidate: MeshRouteCandidate,
    pub external_path: Option<String>,
    pub emitted_inline: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshRouteSnapshot {
    pub scope: MeshRouteScope,
    /// Draft(D) 或本次运行配置(R) 的既有内容哈希，不是采样时间。
    pub config_source: MeshRouteConfigSource,
    pub config_version: Option<String>,
    pub run_generation: Option<u64>,
    pub sampled_at_ms: u64,
    pub load_evidence: MeshRouteLoadEvidence,
    /// 取材期间配置或运行代改变时置 true；此报告不再自称 applied。
    pub snapshot_stale: bool,
    /// 当前单个 `dns-tailscale` 实际指向的节点；无可证实 owner 时为 null。
    pub dns_owner_server_id: Option<String>,
    /// 这里仅解释 mesh force-route 层；前置 custom/app 等规则以例外摘要单列。
    pub preceding_exceptions: Vec<String>,
    /// 节点按配置顺序，节点内可以有多个不同优先级的前缀。
    pub candidates: Vec<MeshRouteCandidate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshRouteCoverage {
    Full,
    Partial,
    None,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeshRouteRelation {
    Equal,
    RequestedWithinEarlier,
    EarlierWithinRequested,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshRouteBlockedBy {
    pub server_id: String,
    pub cidr: String,
    pub relation: MeshRouteRelation,
    /// 只记录此前没有 opaque 前驱的确定 mesh 层归属，故这里恒 true。
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshRouteResolution {
    pub server_id: String,
    pub requested: Vec<SourcedCidr>,
    /// None 表示不能证明；Some([]) 才表示本层确定为零覆盖。
    pub effective: Option<Vec<String>>,
    pub blocked_by: Vec<MeshRouteBlockedBy>,
    pub coverage: MeshRouteCoverage,
    pub invalid: Vec<String>,
    pub excluded_catch_all: Vec<String>,
    pub unknown_reasons: Vec<MeshRouteUnknownReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshRouteReport {
    pub schema_version: u8,
    pub snapshot: MeshRouteSnapshot,
    pub results: Vec<MeshRouteResolution>,
    /// 全局不完整原因；非空时 UI 不得把未列出的候选读成零冲突。
    pub unknown_reasons: Vec<MeshRouteUnknownReason>,
    pub total_candidate_count: usize,
}

/// 按发射端相同的优先级逐段归属，保留按节点展示的顺序。已分配的区间互不重叠，
/// 因此一个节点即使同时声明了 /16 和 /28，也不会让两者之间的 /24 被整段误报。
fn resolve_prefixes(results: &mut [MeshRouteResolution]) -> Option<()> {
    let mut claims: Vec<_> = results
        .iter()
        .enumerate()
        .filter(|(_, result)| result.unknown_reasons.is_empty())
        .flat_map(|(index, result)| {
            result
                .requested
                .iter()
                .map(move |entry| (index, entry.cidr.clone()))
        })
        .collect();
    claims.sort_by_key(|(_, cidr)| mesh_route_host_bits(cidr));

    let mut owned: Vec<(usize, String)> = Vec::new();
    let mut work_left = MAX_REPORT_WORK;
    let mut output_left = MAX_REPORT_CIDRS;
    for (index, cidr) in claims {
        work_left = work_left.checked_sub(owned.len())?;
        let mut carves = Vec::new();
        for (owner, earlier) in &owned {
            if !cidr_contains(&cidr, earlier) {
                continue;
            }
            carves.push(earlier.clone());
            if *owner == index {
                continue;
            }
            let hit = MeshRouteBlockedBy {
                server_id: results[*owner].server_id.clone(),
                cidr: earlier.clone(),
                relation: if cidr == *earlier {
                    MeshRouteRelation::Equal
                } else {
                    MeshRouteRelation::EarlierWithinRequested
                },
                confirmed: true,
            };
            if !results[index].blocked_by.contains(&hit) {
                output_left = output_left.checked_sub(1)?;
                results[index].blocked_by.push(hit);
            }
        }
        let pieces = subtract_cidrs_bounded(&[cidr], &carves, output_left)?;
        output_left -= pieces.len();
        owned.extend(pieces.into_iter().map(|piece| (index, piece)));
    }

    for (owner, piece) in owned {
        results[owner]
            .effective
            .get_or_insert_with(Vec::new)
            .push(piece);
    }
    for result in results.iter_mut().filter(|r| r.unknown_reasons.is_empty()) {
        result.coverage = if result.effective.get_or_insert_with(Vec::new).is_empty() {
            MeshRouteCoverage::None
        } else if result.blocked_by.is_empty() {
            MeshRouteCoverage::Full
        } else {
            MeshRouteCoverage::Partial
        };
    }
    Some(())
}

/// 纯 resolver：只解释已提供的实际候选，不重新推断文件值、候选顺序或内核运行状态。
#[must_use]
pub fn resolve_mesh_route_snapshot(mut snapshot: MeshRouteSnapshot) -> MeshRouteReport {
    if snapshot.candidates.len() > MAX_MESH_ROUTE_REPORT_CANDIDATES {
        let total_candidate_count = snapshot.candidates.len();
        snapshot.candidates.clear();
        return MeshRouteReport {
            schema_version: 1,
            snapshot,
            results: Vec::new(),
            unknown_reasons: vec![MeshRouteUnknownReason::ResourceLimitExceeded],
            total_candidate_count,
        };
    }
    // 磁盘写入及运行代存在都不等于内核加载。非法 scope 组合安全降级。
    if snapshot.scope == MeshRouteScope::Applied
        && (snapshot.run_generation.is_none()
            || snapshot
                .config_version
                .as_ref()
                .is_none_or(String::is_empty)
            || !matches!(
                snapshot.load_evidence,
                MeshRouteLoadEvidence::StartupReady | MeshRouteLoadEvidence::RuntimeCommitted
            )
            || snapshot.config_source != MeshRouteConfigSource::Running
            || snapshot.snapshot_stale)
    {
        snapshot.scope = MeshRouteScope::PersistedUnknown;
    }
    // 当前磁盘文件可能尚未被运行核 reload。保留其 requested 证据，但不能给它
    // effective/confirmed owner；preview 是明确的假设计算，只有它允许离线求差。
    let unacknowledged = snapshot.scope == MeshRouteScope::PersistedUnknown;

    let mut results = Vec::with_capacity(snapshot.candidates.len());
    let mut opaque_predecessor = false;
    let mut input_count = 0usize;
    for candidate in &snapshot.candidates {
        let mut result = MeshRouteResolution {
            server_id: candidate.server_id.clone(),
            requested: Vec::new(),
            effective: None,
            blocked_by: Vec::new(),
            coverage: MeshRouteCoverage::Unknown,
            invalid: Vec::new(),
            excluded_catch_all: Vec::new(),
            unknown_reasons: candidate.unknown_reasons.clone(),
        };
        if !candidate.generated {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::GenerationFailed);
            results.push(result);
            continue;
        }
        let raw = candidate.match_cidrs.as_deref().unwrap_or_default();
        input_count = input_count.saturating_add(raw.len());
        if input_count > MAX_REPORT_CIDRS {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::InputLimitExceeded);
        }
        if candidate.match_cidrs.is_none() || candidate.leg == ForceRouteLeg::PreferredBy {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::OpaqueMatchSet);
        }
        if input_count <= MAX_REPORT_CIDRS {
            for entry in raw {
                match normalize_cidr(&entry.cidr) {
                    Some(cidr) if cidr == "0.0.0.0/0" || cidr == "::/0" => {
                        result.excluded_catch_all.push(cidr);
                    }
                    Some(cidr) => {
                        let normalized = SourcedCidr {
                            cidr,
                            source: entry.source,
                        };
                        if !result.requested.contains(&normalized) {
                            result.requested.push(normalized);
                        }
                    }
                    None => result.invalid.push(entry.cidr.clone()),
                }
            }
        }
        if !result.invalid.is_empty() {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::InvalidCidr);
        }
        if snapshot.snapshot_stale {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::SnapshotStale);
        }
        if unacknowledged {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::FileLoadUnacknowledged);
        }
        if opaque_predecessor {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::EarlierOpaqueMatchSet);
        }

        opaque_predecessor |= !result.unknown_reasons.is_empty();
        results.push(result);
    }
    if resolve_prefixes(&mut results).is_none() {
        // 只处理了一部分前缀时，不能把部分结果当成整个节点的归属。
        for result in results.iter_mut().filter(|r| r.unknown_reasons.is_empty()) {
            result
                .unknown_reasons
                .push(MeshRouteUnknownReason::ResourceLimitExceeded);
            result.blocked_by.clear();
        }
    }
    MeshRouteReport {
        schema_version: 1,
        total_candidate_count: snapshot.candidates.len(),
        snapshot,
        results,
        unknown_reasons: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
