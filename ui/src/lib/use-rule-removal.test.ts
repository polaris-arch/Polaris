import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Rule } from '@/contracts/types';
import { ruleRemovalTargets } from '@/domain/rule-removal';
import type { RuleSubject } from '@/domain/rules';

const fx = vi.hoisted(() => ({
  appState: { rules: [] as Rule[], privacyMode: false, proxyStatus: undefined, loadConfig: vi.fn() },
  stagedState: { enabled: false, entries: [], submit: vi.fn() },
  effective: vi.fn(), update: vi.fn(),
}));
vi.mock('@/store/app-store', () => ({
  useAppStore: { getState: () => fx.appState },
  effectiveCollection: (...args: unknown[]) => fx.effective(...args),
}));
vi.mock('@/store/staged-config-store', () => ({ useStagedConfigStore: { getState: () => fx.stagedState } }));
vi.mock('@/ipc', () => ({ api: { rules: { update: (...args: unknown[]) => fx.update(...args) } } }));

import { submitRuleRemoval } from './use-rule-removal';

const subject: RuleSubject = { kind: 'domain', type: 'domain', value: 'a.example' };
const rule: Rule = { id: 'r', type: 'domain', values: ['a.example', 'keep.example'], action: 'direct', enabled: true };
const [target] = ruleRemovalTargets([rule], subject);
const next = { ...rule, values: ['keep.example'] };

describe('shared checked rule-value removal writer', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    fx.appState.rules = [rule];
    fx.appState.privacyMode = false;
    fx.stagedState.enabled = false;
    fx.effective.mockReturnValue([rule]);
  });

  it('sends direct expected-rule CAS and refreshes stored rules without a runtime assertion', async () => {
    expect(await submitRuleRemoval(target, subject, 'Fixture')).toEqual({ kind: 'saved' });
    expect(fx.update).toHaveBeenCalledExactlyOnceWith(next, 'route', rule);
    expect(fx.appState.loadConfig).toHaveBeenCalledExactlyOnceWith(true);
    expect(fx.stagedState.submit).not.toHaveBeenCalled();
  });

  it.each(['manual', 'automatic', 'ignored'] as const)('preserves native stage disposition: %s', async disposition => {
    fx.stagedState.enabled = true;
    fx.stagedState.submit.mockResolvedValue(disposition);
    expect(await submitRuleRemoval(target, subject, 'Fixture')).toEqual({ kind: 'staged', disposition });
    expect(fx.effective).toHaveBeenCalledExactlyOnceWith('trafficRules', [rule], fx.stagedState.entries);
    expect(fx.stagedState.submit).toHaveBeenCalledExactlyOnceWith({
      id: 'rule:r', kind: 'rule', label: 'Fixture', entityPath: ['trafficRules', 'r'], nextValue: next,
    });
    expect(fx.update).not.toHaveBeenCalled();
    expect(fx.appState.loadConfig).not.toHaveBeenCalled();
  });

  it('fails closed when the selected rule has changed', async () => {
    fx.appState.rules = [{ ...rule, remarks: 'new' }];
    expect(await submitRuleRemoval(target, subject, 'Fixture')).toEqual({ kind: 'blocked', reason: 'stale' });
    expect(fx.update).not.toHaveBeenCalled();
    expect(fx.stagedState.submit).not.toHaveBeenCalled();
  });

  it('fails closed after privacy is enabled and reports write rejection without refreshing', async () => {
    fx.appState.privacyMode = true;
    expect(await submitRuleRemoval(target, subject, 'Fixture')).toEqual({ kind: 'blocked', reason: 'readOnly' });
    expect(fx.update).not.toHaveBeenCalled();
    fx.appState.privacyMode = false;
    fx.update.mockRejectedValue(new Error('synthetic backend refusal'));
    expect(await submitRuleRemoval(target, subject, 'Fixture')).toEqual({ kind: 'failed' });
    expect(fx.appState.loadConfig).not.toHaveBeenCalled();
  });
});
