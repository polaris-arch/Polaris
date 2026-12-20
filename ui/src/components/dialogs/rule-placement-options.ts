import type { TFunction } from 'i18next';
import type { Rule } from '@/contracts/types';
import { currentRuleOrder, type RulePlacement } from '@/domain/rule-placement';
import { ruleTypeNameKey } from '@/domain/rules';
import type { CselOptionLike } from './csel-logic';

export type RulePlacementChoice = 'default' | 'first' | 'last' | 'before';

export function isRulePlacementChoice(value: string): value is RulePlacementChoice {
  return value === 'default' || value === 'first' || value === 'last' || value === 'before';
}

export function rulePlacementOptions(t: TFunction, hasRules: boolean): CselOptionLike[] {
  const choices: RulePlacementChoice[] = hasRules ? ['default', 'first', 'last', 'before'] : ['default', 'first', 'last'];
  return choices.map((value) => ({ value, label: t(`rules.placement.${value}`) }));
}

export function rulePlacementAnchorOptions(
  t: TFunction, locale: string, rules: readonly Rule[], persisted: readonly string[] = [],
): CselOptionLike[] {
  const byId = new Map(rules.map((rule) => [rule.id, rule]));
  const order = currentRuleOrder(rules.map((rule) => rule.id), persisted);
  const number = new Intl.NumberFormat(locale);
  const names = order.map((id) => {
    const rule = byId.get(id)!;
    return rule.remarks?.trim() || t(ruleTypeNameKey(rule.type));
  });
  return order.map((value, i) => ({
    value,
    label: t('rules.placement.positionedName', { name: names[i], number: number.format(i + 1) }),
  }));
}

/** A missing before target is a visible form error, never an implicit default. */
export function chosenRulePlacement(choice: RulePlacementChoice, ruleId: string): RulePlacement | undefined {
  if (choice === 'before') return { kind: 'before', ruleId };
  return choice === 'default' ? undefined : { kind: choice };
}
