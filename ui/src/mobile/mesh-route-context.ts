import type { MeshRouteReport } from '@/contracts/mesh-route-report';
import type { Rule, ServerConfig, UserConfig } from '@/contracts/types';
import { isMeshNode } from '@/domain/endpoint-routes';
import { reportForSavedConfig } from '@/domain/mesh-route-badges';
import { meshOverlapRuleIds } from '@/domain/mesh-rule-overlap';
import { configBaseVersion } from '@/lib/staged-config';
import { meshRouteIsApplied } from './MobileMeshRouteEvidence';

/** A running report describes the visible edit only when both projections still match. */
export function meshRouteMatchesVisibleConfig(
  report: MeshRouteReport | null,
  config: UserConfig | null,
  visible: { servers?: readonly ServerConfig[]; rules?: readonly Rule[] } = {},
): boolean {
  if (report === null || config === null || report.snapshot.configSource !== 'running' ||
      report.snapshot.configVersion === null) return false;
  if (!reportForSavedConfig(report, config)) return false;
  if (visible.servers !== undefined &&
      configBaseVersion(visible.servers) !== configBaseVersion(config.servers ?? [])) return false;
  if (visible.rules !== undefined && configBaseVersion(visible.rules) !==
      configBaseVersion(config.trafficRules ?? config.policyRules ?? config.customRules ?? [])) return false;
  return true;
}

export function verifiedRunningMeshRouteIds(report: MeshRouteReport | null, generation: number | undefined): Set<string> {
  const verified = new Set<string>();
  if (!report || !meshRouteIsApplied(report) || report.snapshot.runGeneration !== generation ||
      report.unknownReasons.length > 0 || report.totalCandidateCount !== report.snapshot.candidates.length ||
      report.results.length !== report.snapshot.candidates.length) return verified;
  report.snapshot.candidates.forEach((candidate, index) => {
    const result = report.results[index];
    if (result.serverId === candidate.serverId && candidate.generated && candidate.matchCidrs !== null &&
        candidate.unknownReasons.length === 0 && result.unknownReasons.length === 0 && result.effective !== null &&
        result.coverage !== 'unknown' && result.blockedBy.every((block) => block.confirmed)) {
      verified.add(candidate.serverId);
    }
  });
  return verified;
}

/** Per-rule hints need a proved intersection with the same visible configuration. */
export function meshRouteRuleHints(
  report: MeshRouteReport | null,
  config: UserConfig | null,
  visibleServers: readonly ServerConfig[],
  visibleRules: Rule[],
  previous: boolean,
  smartMode: boolean,
): { ids: Set<string>; unknown: boolean; contextMismatch: boolean } {
  if (!smartMode || !visibleServers.some(isMeshNode)) {
    return { ids: new Set(), unknown: false, contextMismatch: false };
  }
  const matches = meshRouteMatchesVisibleConfig(report, config, {
    servers: visibleServers, rules: visibleRules,
  });
  const contextMismatch = report?.snapshot.configSource === 'running' && !matches;
  const requested = matches ? report?.results.flatMap((result) => result.requested.map((range) => range.cidr)) ?? [] : [];
  const ids = meshOverlapRuleIds(visibleRules, requested);
  const unknown = report === null || !matches || previous || !meshRouteIsApplied(report) ||
    report.unknownReasons.length > 0 || report.totalCandidateCount > report.snapshot.candidates.length ||
    report.results.length !== report.snapshot.candidates.length ||
    report.results.some((result) => result.effective === null) ||
    report.snapshot.candidates.some((candidate) => candidate.matchCidrs === null);
  return { ids, unknown, contextMismatch };
}
