import { currentRuleOrder } from './rule-placement';
import type { NetworkProfile, ResolvedProbe, Rule } from '@/contracts/types';

export const BUILTIN_NETENV_DHCP_ID = 'builtin-netenv-dhcp';

export interface NetworkProfileDraft {
  name: string;
  ssids: readonly string[];
}

export type NetworkProfileFormError = 'name' | 'noCriteria' | 'ssid';

const utf8 = new TextEncoder();
export function isValidSsid(value: string): boolean {
  return value.length > 0 && utf8.encode(value).length <= 32;
}

export function validateNetworkProfileDraft(draft: NetworkProfileDraft): NetworkProfileFormError | null {
  if (!draft.name.trim()) return 'name';
  const ssids = draft.ssids.filter((ssid) => ssid.length > 0);
  if (ssids.length === 0) return 'noCriteria';
  return ssids.every(isValidSsid) ? null : 'ssid';
}

export function buildNetworkProfile(
  draft: NetworkProfileDraft & { enabled: boolean },
  id: string,
  originalName?: string,
): NetworkProfile {
  const ssids = [...new Set(draft.ssids.filter((ssid) => ssid.length > 0))];
  return {
    id,
    name: draft.name === originalName ? originalName : draft.name.trim(),
    enabled: draft.enabled,
    match: ssids.length ? { ssids } : {},
  };
}

export interface WifiSceneOverlap {
  ssid: string;
  profileNames: string[];
}

/** Scene overlap is a warning, not a change to how rules match. */
export function networkProfileWifiOverlaps(
  profile: NetworkProfile,
  profiles: readonly NetworkProfile[] = [],
): WifiSceneOverlap[] {
  if (!profile.enabled) return [];
  const matches = new Map(
    [...new Set(profile.match?.ssids ?? [])].filter(isValidSsid).map(ssid => [ssid, [] as string[]]),
  );
  if (!matches.size) return [];
  for (const other of profiles) {
    if (!other.enabled || other.id === profile.id) continue;
    for (const ssid of new Set(other.match?.ssids)) matches.get(ssid)?.push(other.name);
  }
  return [...matches].flatMap(([ssid, profileNames]) => profileNames.length ? [{ ssid, profileNames }] : []);
}

/** 引用计数：被多少条流量规则、多少条 DNS 规则引用（删除确认与列表都用它）。 */
export function profileRefCounts(
  profileId: string,
  trafficRules: readonly Rule[],
  dnsRules: readonly Rule[],
): { route: number; dns: number } {
  const n = (rules: readonly Rule[]) => rules.filter((r) => r.networkProfileId === profileId).length;
  return { route: n(trafficRules), dns: n(dnsRules) };
}

/** Reasons for the separate DHCP resolver and existing generic UI fallback. */
export const PROBE_REASON_KEYS: Readonly<Record<string, string>> = {
  profileInvalid: 'rules.networkProfile.reasonProfileInvalid',
  dhcpNeedsPrivilege: 'rules.networkProfile.reasonDhcpNeedsPrivilege',
  dhcpMonitorMissing: 'rules.networkProfile.reasonDhcpMonitorMissing',
};
export const PROBE_REASON_FALLBACK_KEY = 'rules.networkProfile.reasonUnknown';

export function probeReasonKey(reason: string | null): string {
  return (reason && PROBE_REASON_KEYS[reason]) || PROBE_REASON_FALLBACK_KEY;
}

/** IPC status describes the saved criteria. A staged edit may display a different profile with the same ID. */
export function resolvedProfilesForConfig(
  results: ResolvedProbe[],
  saved: readonly NetworkProfile[] | undefined,
  displayed: readonly NetworkProfile[] | undefined,
): ResolvedProbe[] {
  if (!saved?.length || !displayed?.length) return [];
  if (saved === displayed) return results;
  const savedById = new Map(saved.map((profile) => [profile.id, profile]));
  const displayedById = new Map(displayed.map((profile) => [profile.id, profile]));
  return results.filter(({ profileId }) => {
    const stored = savedById.get(profileId);
    const current = displayedById.get(profileId);
    if (!stored || !current || stored.enabled !== current.enabled) return false;
    const storedNames = new Set(stored.match?.ssids?.filter((ssid) => ssid !== ''));
    const currentNames = new Set(current.match?.ssids?.filter((ssid) => ssid !== ''));
    return storedNames.size === currentNames.size && [...currentNames].every((ssid) => storedNames.has(ssid));
  });
}

export type ProfileMatch = 'matched' | 'unmatched' | 'unknown';

function profileMatch(result: ResolvedProbe | undefined): ProfileMatch {
  if (result?.matched === true) return 'matched';
  if (result?.matched === false) return 'unmatched';
  return 'unknown';
}

export const PROFILE_MATCH_KEYS: Readonly<Record<ProfileMatch, string>> = {
  matched: 'rules.networkProfile.matchIn',
  unmatched: 'rules.networkProfile.matchOut',
  unknown: 'rules.networkProfile.matchUnknown',
};

export const PROFILE_MATCH_DOT_CLASS: Readonly<Record<ProfileMatch, string>> = {
  matched: 'dot ok',
  unmatched: 'dot idle',
  unknown: 'dot np-unknown',
};

export type ProfileRowStatus =
  | { state: 'disabled' }
  | { state: 'unavailable'; messageKey: string }
  | { state: 'ok'; match: ProfileMatch };

export function profileRowStatus(
  profile: NetworkProfile,
  resolved: readonly ResolvedProbe[] | null,
): ProfileRowStatus {
  if (!profile.enabled) return { state: 'disabled' };
  if (!profile.match?.ssids?.some((ssid) => ssid.length > 0)) {
    return { state: 'unavailable', messageKey: 'rules.networkProfile.ssidMissing' };
  }
  const result = resolved?.find((item) => item.profileId === profile.id);
  if (result?.available === false) {
    return { state: 'unavailable', messageKey: probeReasonKey(result.reason) };
  }
  return { state: 'ok', match: profileMatch(result) };
}

export type RuleProfileBadge = { state: 'missing' } | (ProfileRowStatus & { name: string });

export function ruleProfileBadge(
  rule: Rule,
  profiles: readonly NetworkProfile[],
  resolved: readonly ResolvedProbe[] | null,
): RuleProfileBadge | null {
  if (!rule.networkProfileId) return null;
  const profile = profiles.find((p) => p.id === rule.networkProfileId);
  return profile ? { ...profileRowStatus(profile, resolved), name: profile.name } : { state: 'missing' };
}

export function criteriaSummary(profile: NetworkProfile): { count: number; sample: string } {
  const ssids = profile.match?.ssids ?? [];
  return { count: ssids.length, sample: ssids.slice(0, 2).join(', ') + (ssids.length > 2 ? '…' : '') };
}

/** Existing scene-default ordering; shares the custom-rule sequence normalization. */
export function orderWithNewRuleFirst(
  ruleIds: readonly string[], persistedOrder: readonly string[], newId: string,
): string[] {
  return [newId, ...currentRuleOrder(ruleIds, persistedOrder).filter((id) => id !== newId)];
}
