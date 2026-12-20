import { describe, expect, it } from 'vitest';
import type { Rule, RuleCondition } from '@/contracts/types';
import type { RuleSubject } from './rules';
import { planRuleRemoval, ruleRemovalTargets } from './rule-removal';

const domain = (value: string): RuleSubject => ({ kind: 'domain', type: 'domain', value });
const ip = (value: string): RuleSubject => ({ kind: 'ip', type: 'ipCidr', value });
const condition = (type: RuleCondition['type'], ...values: string[]): RuleCondition => ({ type, values });
const single = (id: string, cond: RuleCondition, fields: Partial<Rule> = {}): Rule => ({
  id, ...cond, action: 'direct', enabled: true, ...fields,
});
const multi = (id: string, combineMode: Rule['combineMode'], conditions: RuleCondition[], fields: Partial<Rule> = {}): Rule =>
  single(id, conditions[0], { combineMode, conditions, ...fields });
const subject = domain(' ExaMPLE.test ');

describe('exact remove-from-rule shortcut', () => {
  it.each(['and', 'or'] as const)('changes only the selected condition in a %s rule and maintains its mirror', mode => {
    const first = condition('domain', 'example.test', 'EXAMPLE.TEST', 'sub.example.test', 'different.test');
    const second = condition('domainSuffix', 'example.test', 'other.test');
    const third = condition('domain', 'EXAMPLE.TEST', 'leaf.test');
    const source = multi('route', mode, [first, second, third], {
      remarks: 'test rule', enabled: false, bypassFakeIP: true,
      networkProfileId: 'guest', targetServerId: 'fixture', effects: { route: { action: 'direct' } },
    });
    const other = single('other', condition('domain', 'example.test', 'separate.test'));
    const rules = [source, other] as const;
    const snapshot = structuredClone(rules);

    const targets = ruleRemovalTargets(rules, subject);
    expect(targets.map(({ ruleId, condIndex, removedCount, block }) => [ruleId, condIndex, removedCount, block]))
      .toEqual([['route', 0, 2, null], ['route', 2, 1, null], ['other', 0, 1, null]]);

    const firstResult = planRuleRemoval(rules, targets[0], subject);
    expect(firstResult).toEqual({ ok: true, next: {
      ...source, values: ['sub.example.test', 'different.test'],
      conditions: [condition('domain', 'sub.example.test', 'different.test'), second, third],
    }, removedCount: 2 });
    if (!firstResult.ok) throw Error('expected an update');
    expect(firstResult.next.values).toBe(firstResult.next.conditions?.[0].values);
    expect(firstResult.next.conditions?.[1]).toBe(second);
    expect(firstResult.next.conditions?.[2]).toBe(third);

    const secondResult = planRuleRemoval(rules, targets[1], subject);
    expect(secondResult).toEqual({ ok: true, next: {
      ...source, conditions: [first, second, condition('domain', 'leaf.test')],
    }, removedCount: 1 });
    if (!secondResult.ok) throw Error('expected an update');
    expect(secondResult.next.values).toBe(source.values);
    expect(secondResult.next.conditions?.[0]).toBe(first);
    expect(secondResult.next.effects).toBe(source.effects);
    expect(rules).toEqual(snapshot);
  });

  it('supports single-condition storage without rewriting its form or other fields', () => {
    const rule = single('simple', condition('domain', 'EXAMPLE.TEST', 'stays.test'), { remarks: 'keep me' });
    const [target] = ruleRemovalTargets([rule], subject);
    expect(planRuleRemoval([rule], target, domain('example.test'))).toEqual({
      ok: true, next: { ...rule, values: ['stays.test'] }, removedCount: 1,
    });
    expect(rule.values).toEqual(['EXAMPLE.TEST', 'stays.test']);
    expect(rule).not.toHaveProperty('conditions');
  });

  it.each([
    [ip('192.0.2.9/32'), ['192.0.2.9', '192.0.2.9/32', '192.0.2.0/24', '192.0.2.10', '::ffff:192.0.2.9'], ['192.0.2.0/24', '192.0.2.10', '::ffff:192.0.2.9']],
    [ip('2001:DB8::a'), ['2001:db8:0:0:0000:0:0:A/128', '2001:db8::a', '2001:db8::/64', '2001:db8::b'], ['2001:db8::/64', '2001:db8::b']],
  ] as const)('matches only full host equality, never containing prefixes or IPv4/IPv6 cross-family aliases: %o', (probe, values, remaining) => {
    const destination = single('dest', condition('ipCidr', ...values));
    const source = single('src', condition('sourceIpCidr', probe.value, '203.0.113.15'));
    const rules = [source, destination];
    const targets = ruleRemovalTargets(rules, probe);
    expect(targets).toHaveLength(1);
    expect(targets[0]).toMatchObject({ ruleId: 'dest', removedCount: 2 });
    expect(planRuleRemoval(rules, targets[0], probe)).toEqual({
      ok: true, next: { ...destination, values: remaining }, removedCount: 2,
    });
  });

  it.each([
    condition('domainSuffix', 'example.test'),
    condition('domainKeyword', 'example.test'),
    condition('domainRegex', 'example.test'),
    condition('domain', 'a.example.test', '*.example.test'),
    condition('geosite', 'example.test'),
    condition('ipCidr', '192.0.2.0/24'),
  ])('does not treat non-exact matches as removal targets: %o', cond => {
    const rule = single('other', cond);
    expect(ruleRemovalTargets([rule], subject)).toEqual([]);
    expect(ruleRemovalTargets([rule], ip('192.0.2.9'))).toEqual([]);
  });

  it.each([
    domain('*.example.test'), domain('192.0.2.9'), domain('192.0.2.9.'), domain('0192.0.2.9'),
    domain('2130706433'), ip('2001:db8::/64'), ip('192.0.2.9/24'), ip('fe80::a%en0'),
    { kind: 'process', type: 'processName', value: 'curl' } as const,
    { kind: 'domain', type: 'domainSuffix', value: 'example.test' } as const,
  ])('rejects unsupported observed subjects: %o', probe => {
    const rule = single('only', condition('domain', 'example.test', 'keep.test'));
    const [target] = ruleRemovalTargets([rule], subject);
    expect(ruleRemovalTargets([rule], probe)).toEqual([]);
    expect(planRuleRemoval([rule], target, probe)).toEqual({ ok: false, reason: 'unsupported' });
  });

  it.each(['and', 'or'] as const)('blocks removal of the last equivalent match in a %s condition', mode => {
    const rule = multi('blocked', mode, [
      condition('domain', 'example.test', 'EXAMPLE.TEST', ''),
      condition('domain', 'different.test'),
    ]);
    const [target] = ruleRemovalTargets([rule], subject);
    expect(target).toMatchObject({ block: 'lastValue', removedCount: 2 });
    expect(planRuleRemoval([rule], target, subject)).toEqual({ ok: false, reason: 'lastValue' });

    const host = single('host', condition('ipCidr', '2001:db8::a'));
    const [hostTarget] = ruleRemovalTargets([host], ip('2001:db8::a/128'));
    expect(planRuleRemoval([host], hostTarget, ip('2001:db8::a'))).toEqual({ ok: false, reason: 'lastValue' });
  });

  it('rejects deleted, duplicate, repurposed, changed or reordered targets against the immutable snapshot', () => {
    const first = condition('domain', 'example.test', 'keep.test');
    const second = condition('ipCidr', '192.0.2.1');
    const rule = multi('mutable', 'and', [first, second]);
    const [target] = ruleRemovalTargets([rule], subject);
    const cases: readonly Rule[][] = [
      [], [rule, { ...rule }], [multi('mutable', 'and', [second, first])],
      [{ ...rule, enabled: false }], [{ ...rule, values: ['example.test', 'new.test'] }],
      [{ ...rule, remarks: 'changed after clicking' }], [{ ...rule, id: 'fresh' }],
    ];
    for (const live of cases) expect(planRuleRemoval(live, target, subject)).toEqual({ ok: false, reason: 'stale' });
    expect(planRuleRemoval([rule], target, domain('keep.test'))).toEqual({ ok: false, reason: 'stale' });
    expect(planRuleRemoval([rule], { ...target, condIndex: 25 }, subject)).toEqual({ ok: false, reason: 'stale' });
    expect(ruleRemovalTargets([rule, { ...rule }], subject)).toEqual([]);
    first.values.push('external-edit.test');
    expect(planRuleRemoval([rule], target, subject)).toEqual({ ok: false, reason: 'stale' });
  });

  it('rejects a same-type condition without the exact value and never mutates frozen inputs', () => {
    const first = condition('domain', 'example.test', 'keep.test');
    const second = condition('domain', 'unrelated.test');
    const rule = multi('frozen', 'and', [first, second]);
    for (const cond of [first, second]) {
      Object.freeze(cond.values);
      Object.freeze(cond);
    }
    Object.freeze(rule.conditions);
    Object.freeze(rule);
    const rules = Object.freeze([rule]);
    const [target] = ruleRemovalTargets(rules, subject);
    expect(planRuleRemoval(rules, target, subject)).toMatchObject({ ok: true, removedCount: 1 });
    expect(planRuleRemoval(rules, { ...target, condIndex: 1 }, subject)).toEqual({
      ok: false, reason: 'notPresent',
    });
    expect(rule.values).toEqual(['example.test', 'keep.test']);
  });

  it('does not silently normalize an inconsistent existing first-condition mirror', () => {
    const rule = multi('broken mirror', 'and', [
      condition('domain', 'different.test', 'other.test'),
      condition('domain', 'example.test', 'keep.test'),
    ], { values: ['example.test', 'broken.test'] });
    expect(ruleRemovalTargets([rule], subject)).toEqual([]);
  });

  it('keeps the selected rule valid if only list order or a different rule has changed', () => {
    const rule = single('selected', condition('domain', '1.2.3.4.example.test', 'keep.test'));
    const other = single('other', condition('domain', 'another.test'));
    const probe = domain('1.2.3.4.EXAMPLE.test');
    const [target] = ruleRemovalTargets([rule, other], probe);
    expect(planRuleRemoval([{ ...other, enabled: false }, structuredClone(rule)], target, probe)).toEqual({
      ok: true, next: { ...rule, values: ['keep.test'] }, removedCount: 1,
    });
  });
});
