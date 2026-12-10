import { describe, expect, it } from 'vitest';
import type { NetworkProfile, ResolvedProbe, Rule } from '@/contracts/types';
import {
  BUILTIN_NETENV_DHCP_ID, PROFILE_MATCH_DOT_CLASS, PROFILE_MATCH_KEYS,
  buildNetworkProfile, criteriaSummary, isValidSsid, networkProfileWifiOverlaps, orderWithNewRuleFirst,
  probeReasonKey, profileRefCounts, profileRowStatus, resolvedProfilesForConfig, ruleProfileBadge,
  validateNetworkProfileDraft,
} from './network-profile';

const profile: NetworkProfile = { id: 'np-office', name: 'Office', enabled: true, match: { ssids: [' Office ' ] } };
const rule: Rule = {
  id: 'r', networkProfileId: profile.id, type: 'domain', values: ['office.example'], action: 'direct', enabled: true,
};
const resolved: ResolvedProbe = { profileId: profile.id, available: true, reason: null, matched: null };

describe('network profiles use exact Wi-Fi names', () => {
  it('requires a name and a non-empty SSID and checks the UTF-8 byte limit', () => {
    expect(validateNetworkProfileDraft({ name: ' ', ssids: ['Wi-Fi'] })).toBe('name');
    expect(validateNetworkProfileDraft({ name: 'Office', ssids: [''] })).toBe('noCriteria');
    expect(validateNetworkProfileDraft({ name: 'Office', ssids: ['界'.repeat(11)] })).toBe('ssid');
    expect(isValidSsid('界'.repeat(10) + 'AB')).toBe(true);
    expect(isValidSsid(' ')).toBe(true);
  });

  it('retains exact SSIDs, removes only blanks and exact duplicates, and keeps the id', () => {
    const ssids = ['Office', 'office', ' Office ', ' ', 'Office', ''];
    expect(buildNetworkProfile({ name: ' Office ', ssids, enabled: true }, profile.id)).toEqual({
      ...profile,
      match: { ssids: ssids.slice(0, 4) },
    });
    expect(criteriaSummary({ ...profile, match: { ssids } })).toEqual({ count: 6, sample: 'Office, office…' });
  });

  it('shows each exact overlap with other enabled scenes only, including after re-enabling', () => {
    const other = (id: string, ssids: string[], enabled = true): NetworkProfile => ({
      id, name: id, enabled, match: { ssids },
    });
    const local = other('local', ['Office', ' Office ', 'Office', 'office']);
    const profiles = [
      local,
      other('Workshop', ['Office', 'Office', ' Office ']),
      other('Meeting', ['Office', ' Office']),
      other('Disabled', ['Office', 'office'], false),
    ];
    expect(networkProfileWifiOverlaps({ ...local, enabled: false }, profiles)).toEqual([]);
    expect(networkProfileWifiOverlaps(local, profiles)).toEqual([
      { ssid: 'Office', profileNames: ['Workshop', 'Meeting'] },
      { ssid: ' Office ', profileNames: ['Workshop'] },
    ]);
    expect(networkProfileWifiOverlaps(other('new', ['office', 'OFFICE', ' Office']), profiles)).toEqual([
      { ssid: 'office', profileNames: ['local'] },
      { ssid: ' Office', profileNames: ['Meeting'] },
    ]);
  });

  it('keeps a legacy profile and its references visible with a clear correction', () => {
    const legacy = { ...profile, match: {} };
    expect(profileRefCounts(legacy.id, [rule], [rule])).toEqual({ route: 1, dns: 1 });
    expect(ruleProfileBadge(rule, [legacy], [{ ...resolved, matched: true }])).toEqual({
      state: 'unavailable', name: profile.name, messageKey: 'rules.networkProfile.ssidMissing',
    });
    expect(ruleProfileBadge(rule, [], null)).toEqual({ state: 'missing' });
    expect(ruleProfileBadge({ ...rule, networkProfileId: undefined }, [profile], null)).toBeNull();
  });

  it('distinguishes saved enablement, explicit invalidity, and three reported match states', () => {
    const invalid: ResolvedProbe = { ...resolved, available: false, reason: 'profileInvalid', matched: false };
    expect(profileRowStatus({ ...profile, enabled: false }, [invalid])).toEqual({ state: 'disabled' });
    expect(profileRowStatus(profile, [invalid])).toEqual({ state: 'unavailable', messageKey: probeReasonKey('profileInvalid') });
    for (const [matched, match] of [[true, 'matched'], [false, 'unmatched'], [null, 'unknown']] as const) {
      expect(profileRowStatus(profile, [{ ...resolved, matched }])).toEqual({ state: 'ok', match });
    }
    expect(profileRowStatus(profile, null)).toEqual({ state: 'ok', match: 'unknown' });
    expect(PROFILE_MATCH_DOT_CLASS.unknown).not.toBe(PROFILE_MATCH_DOT_CLASS.unmatched);
    expect(PROFILE_MATCH_KEYS.unknown).not.toBe(PROFILE_MATCH_KEYS.unmatched);
  });

  it('only carries saved match receipts into a draft with the same exact criterion', () => {
    const second = { ...profile, id: 'np-other', match: { ssids: ['Home', 'HOME'] } };
    const disk = [profile, second];
    const receipts = [{ ...resolved, matched: true }, { ...resolved, profileId: second.id, matched: false }];
    expect(resolvedProfilesForConfig(receipts, disk, [
      { ...profile, name: 'Renamed' }, { ...second, match: { ssids: ['HOME', 'Home', ''] } },
    ])).toEqual(receipts);
    const draft = { ...profile, match: { ssids: ['Office'] } };
    const applicable = resolvedProfilesForConfig(receipts, disk, [draft, second]);
    expect(profileRowStatus(draft, applicable)).toEqual({ state: 'ok', match: 'unknown' });
    expect(applicable).toEqual([receipts[1]]);
  });

  it('keeps the independent DHCP resolver identity and reason mapping', () => {
    expect(BUILTIN_NETENV_DHCP_ID).toBe('builtin-netenv-dhcp');
    expect(probeReasonKey('dhcpNeedsPrivilege')).toBe('rules.networkProfile.reasonDhcpNeedsPrivilege');
    expect(probeReasonKey('dhcpMonitorMissing')).toBe('rules.networkProfile.reasonDhcpMonitorMissing');
    expect(probeReasonKey(null)).toBe('rules.networkProfile.reasonUnknown');
  });
});

describe('orderWithNewRuleFirst（spec §3.4-4：新建带场景的规则插到最前）', () => {
  it('新 id 在首位，其余按持久化顺序、不在序里的按集合顺序补在后面', () => {
    expect(orderWithNewRuleFirst(['a', 'b', 'c', 'new'], ['c', 'a'], 'new')).toEqual(['new', 'c', 'a', 'b']);
  });
  it('持久化顺序里的陈旧 id 与重复 id 被丢弃；结果恰是集合的一个排列（rules_reorder 的前提）', () => {
    const out = orderWithNewRuleFirst(['a', 'b', 'new'], ['gone', 'b', 'b', 'a'], 'new');
    expect(out).toEqual(['new', 'b', 'a']);
    expect([...out].sort()).toEqual(['a', 'b', 'new']);
  });
  it('新 id 尚不在集合里（直写腿：先算后 add 之前的集合）也只出现一次', () => {
    expect(orderWithNewRuleFirst(['a', 'b'], ['b', 'a'], 'new')).toEqual(['new', 'b', 'a']);
  });
});
