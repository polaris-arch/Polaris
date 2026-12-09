import { isObservedIosVpn } from '@/domain/actual-exit';
import { planRuleRemoval, type RuleRemovalPlan, type RuleRemovalTarget } from '@/domain/rule-removal';
import type { RuleSubject } from '@/domain/rules';
import { api } from '@/ipc';
import { editRoute } from '@/lib/staged-config';
import { effectiveCollection, useAppStore } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { getStagingActive } from '@/store/use-staging-active';

type RemovalBlock = Extract<RuleRemovalPlan, { ok: false }>['reason'] | 'readOnly';

export type RuleRemovalSubmission =
  | { kind: 'blocked'; reason: RemovalBlock }
  | { kind: 'staged'; disposition: 'automatic' | 'manual' | 'ignored' }
  | { kind: 'saved' }
  | { kind: 'failed' };

/** Revalidate at confirmation; stage through the existing transaction or use direct native CAS. */
export async function submitRuleRemoval(
  target: RuleRemovalTarget, subject: RuleSubject, label: string,
): Promise<RuleRemovalSubmission> {
  const state = useAppStore.getState();
  if (state.privacyMode || isObservedIosVpn(state.proxyStatus)) return { kind: 'blocked', reason: 'readOnly' };
  const staged = useStagedConfigStore.getState();
  const stagingEnabled = getStagingActive();
  const useStaged = editRoute('trafficRules', stagingEnabled) === 'staged';
  const rules = useStaged ? effectiveCollection('trafficRules', state.rules, staged.entries) : state.rules;
  const plan = planRuleRemoval(rules, target, subject);
  if (!plan.ok) return { kind: 'blocked', reason: plan.reason };
  const base = rules.find(rule => rule.id === target.ruleId);
  if (!base) return { kind: 'blocked', reason: 'stale' };

  try {
    if (useStaged) {
      const disposition = await staged.submit({
        id: 'rule:' + plan.next.id, kind: 'rule', label,
        entityPath: ['trafficRules', plan.next.id], nextValue: plan.next,
      });
      return { kind: 'staged', disposition };
    }
    await api.rules.update(plan.next, 'route', base);
    void state.loadConfig(true);
    return { kind: 'saved' };
  } catch {
    return { kind: 'failed' };
  }
}
