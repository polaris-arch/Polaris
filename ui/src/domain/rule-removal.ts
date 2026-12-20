import type { Rule, RuleCondition } from '@/contracts/types';
import { configCanonicalText } from '@/lib/staged-config';
import { ipCidrIdentity } from './ip-cidr';
import { ruleConditions, validateRuleValue, type RuleSubject } from './rules';

type ExactRemovalType = Extract<RuleCondition['type'], 'domain' | 'ipCidr'>;
type SubjectIdentity = { type: ExactRemovalType; key: string };

export interface RuleRemovalTarget {
  readonly ruleId: string;
  /** Conditions have no IDs; the ordinal is only valid against this exact rule snapshot. */
  readonly condIndex: number;
  readonly type: ExactRemovalType;
  readonly subjectKey: string;
  readonly snapshot: string;
  readonly removedCount: number;
  readonly block: 'lastValue' | null;
}

export type RuleRemovalPlan =
  | { ok: true; next: Rule; removedCount: number }
  | { ok: false; reason: 'unsupported' | 'stale' | 'notPresent' | 'lastValue' };

function valueKey(type: ExactRemovalType, raw: string): string | undefined {
  const value = raw.trim();
  if (!validateRuleValue(type, value)) return undefined;
  if (type === 'domain') {
    // The generic domain validator permits globs and numeric IP-shaped labels.
    return value.includes('*') || /^[\d.]+$/.test(value) ? undefined : value.toLowerCase();
  }
  const identity = ipCidrIdentity(value);
  return identity && /^(v4:.*\/32|v6:.*\/128)$/.test(identity) ? identity : undefined;
}

function exactSubject(subject: RuleSubject): SubjectIdentity | undefined {
  if (!((subject.kind === 'domain' && subject.type === 'domain')
      || (subject.kind === 'ip' && subject.type === 'ipCidr'))) return undefined;
  const key = valueKey(subject.type, subject.value);
  return key === undefined ? undefined : { type: subject.type, key };
}

function removalInCondition(cond: RuleCondition, subject: SubjectIdentity) {
  if (cond.type !== subject.type) return undefined;
  const remaining = cond.values.filter(value => valueKey(subject.type, value) !== subject.key);
  const removedCount = cond.values.length - remaining.length;
  if (removedCount === 0) return undefined;
  // Never leave an empty (or effectively empty) condition which the builder could drop.
  const hasRemaining = remaining.some(value => validateRuleValue(cond.type, value));
  return { remaining, removedCount, block: hasRemaining ? null : 'lastValue' } as const;
}

function hasConsistentMirror(rule: Rule, first: RuleCondition): boolean {
  return first.type === rule.type && configCanonicalText(first.values) === configCanonicalText(rule.values);
}

/** Lists exact occurrences only, including a disabled target when it would empty its condition. */
export function ruleRemovalTargets(rules: readonly Rule[], subject: RuleSubject): RuleRemovalTarget[] {
  const exact = exactSubject(subject);
  if (!exact) return [];
  const counts = new Map<string, number>();
  for (const { id } of rules) counts.set(id, (counts.get(id) ?? 0) + 1);
  return rules.flatMap(rule => {
    const conds = ruleConditions(rule);
    if (counts.get(rule.id) !== 1 || !hasConsistentMirror(rule, conds[0])) return [];
    let snapshot: string | undefined;
    return conds.flatMap((cond, condIndex) => {
      const removal = removalInCondition(cond, exact);
      return removal ? [{
        ruleId: rule.id, condIndex, type: exact.type, subjectKey: exact.key,
        snapshot: snapshot ??= configCanonicalText(rule),
        removedCount: removal.removedCount, block: removal.block,
      }] : [];
    });
  });
}

/** Verify a single explicit target against the live read, then make a new rule without writing it. */
export function planRuleRemoval(
  rules: readonly Rule[], target: RuleRemovalTarget, subject: RuleSubject,
): RuleRemovalPlan {
  const exact = exactSubject(subject);
  if (!exact) return { ok: false, reason: 'unsupported' };
  if (exact.type !== target.type || exact.key !== target.subjectKey) return { ok: false, reason: 'stale' };
  const matching = rules.filter(rule => rule.id === target.ruleId);
  if (matching.length !== 1 || configCanonicalText(matching[0]) !== target.snapshot) {
    return { ok: false, reason: 'stale' };
  }
  const rule = matching[0];
  const conds = ruleConditions(rule);
  const cond = conds[target.condIndex];
  if (!cond || cond.type !== exact.type || !hasConsistentMirror(rule, conds[0])) {
    return { ok: false, reason: 'stale' };
  }
  const removal = removalInCondition(cond, exact);
  if (!removal) return { ok: false, reason: 'notPresent' };
  if (removal.block) return { ok: false, reason: removal.block };

  const next: Rule = { ...rule };
  if (target.condIndex === 0) next.values = removal.remaining;
  if (rule.conditions?.length) {
    next.conditions = rule.conditions.map((item, index) =>
      index === target.condIndex ? { ...item, values: removal.remaining } : item,
    );
  }
  return { ok: true, next, removedCount: removal.removedCount };
}
