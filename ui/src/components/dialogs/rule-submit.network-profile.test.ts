import { useAppStore } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const ipc = vi.hoisted(() => ({
  add: vi.fn(),
  update: vi.fn(),
  validateRegex: vi.fn(),
}));
vi.mock('@/ipc', async (importOriginal) => {
  const real = await importOriginal<typeof import('@/ipc')>();
  return { ...real, api: { ...real.api, rules: { ...real.api.rules, add: ipc.add, update: ipc.update, validateRegex: ipc.validateRegex } } };
});
vi.mock('@/lib/error-handler', () => ({ toast: { error: vi.fn(), success: vi.fn(), info: vi.fn() } }));
import type { TFunction } from 'i18next';
import { IpcError } from '@/ipc';
import type { Rule, UserConfig } from '@/contracts/types';
import { revertEntry, type StagedEntry } from '@/lib/staged-config';
import { submitRule, type RuleSubmitArgs } from './rule-submit';
import { conditionDraft, formatConditionValues, selectedValueSet, toggleCondValueAt } from './rule-cond';

/**
 * RuleDialog「生效网络」的写侧（spec §8.3「RuleDialog 生效网络读写」）：走暂存腿（零 IPC），
 * 断言落进条目的 `networkProfileId`。读侧（编辑态从 base 预填）是 `useState(base?.networkProfileId ?? '')`
 * 一行，由下面的编辑用例间接覆盖：base 带什么、不改就原样写回。
 */
const t = ((key: string) => key) as TFunction;

function args(over: Partial<RuleSubmitArgs>): { a: RuleSubmitArgs; staged: StagedEntry[]; submitEdit: ReturnType<typeof vi.fn<RuleSubmitArgs["submitEdit"]>> } {
  const staged: StagedEntry[] = [];
  const submitEdit = vi.fn<RuleSubmitArgs["submitEdit"]>(async (first, ...related) => {
    staged.push(first, ...related);
    return 'manual';
  });
  const a: RuleSubmitArgs = {
    t,
    conds: [{ t: 'domainSuffix', v: 'corp.example' }],
    name: '公司域名',
    setErrName: () => {},
    networkProfileId: '',
    logic: 'or',
    target: 'direct',
    dnsAction: 'server:builtin-domestic',
    dnsFallbackAction: 'server:builtin-domestic',
    dnsResolver: 'direct',
    dnsAnswerMode: 'real',
    dnsPredefinedRcode: 'NOERROR',
    dnsPredefinedAnswer: '',
    dnsPredefinedNs: '',
    dnsPredefinedExtra: '',
    isEdit: false,
    initialPlane: 'route',
    stagingEnabled: true,
    submitEdit,
    close: () => {},
    loadConfig: () => {},
    setSubmitting: () => {},
    ...over,
  };
  return { a, staged, submitEdit };
}

const base: Rule = {
  id: 'r-1',
  type: 'domainSuffix',
  values: ['corp.example'],
  action: 'direct',
  enabled: true,
  remarks: '公司域名',
  networkProfileId: 'np-corp',
  effects: { route: { action: 'direct' } },
};

beforeEach(() => { ipc.validateRegex.mockReset().mockImplementation(async (patterns: string[]) => patterns.map(() => true)); useAppStore.setState({ rules: [base], dnsRules: [base], proxyStarting: true, proxyStopping: false }); useStagedConfigStore.setState({ enabled: true, entries: [] }); });

describe('submitRule · networkProfileId', () => {
  it('新建：选了场景 ⇒ 写入；任何网络 ⇒ 不写这个键', async () => {
    const withProfile = args({ networkProfileId: 'np-corp' });
    await submitRule(withProfile.a);
    expect((withProfile.staged[0].nextValue as Rule).networkProfileId).toBe('np-corp');

    const any = args({});
    await submitRule(any.a);
    expect('networkProfileId' in (any.staged[0].nextValue as Rule)).toBe(false);
  });

  it('finishes a retry in the same rule editor only while its input is current', async () => {
    const close = vi.fn();
    let current = true;
    const x = args({ close, isCurrent: () => current, ownsReceipt: () => true });
    x.submitEdit.mockResolvedValueOnce('ignored');
    await submitRule(x.a);
    expect(close).not.toHaveBeenCalled();
    const retry = x.submitEdit.mock.calls[0][0].retry!;
    const write = vi.fn(async () => {
      current = false; // A picker covers the same editor after dispatch.
      return 'automatic' as const;
    });
    await retry.run(write);
    await retry.run(write);
    expect(write).toHaveBeenCalledOnce();
    expect(close).toHaveBeenCalledExactlyOnceWith('submitted');
  });

  it('编辑：保持原场景原样写回；改成任何网络 ⇒ 清掉（序列化后键消失）', async () => {
    const keep = args({ isEdit: true, base, networkProfileId: 'np-corp' });
    await submitRule(keep.a);
    expect((keep.staged[0].nextValue as Rule).networkProfileId).toBe('np-corp');

    const clear = args({ isEdit: true, base, networkProfileId: '' });
    await submitRule(clear.a);
    const next = JSON.parse(JSON.stringify(clear.staged[0].nextValue)) as Rule;
    expect('networkProfileId' in next).toBe(false);
  });

  it('DNS 平面同一字段（一个字段覆盖两个平面，spec §3.2 方案 A）', async () => {
    const dns = args({ initialPlane: 'dns', networkProfileId: 'np-corp', dnsAction: 'server:builtin-netenv-dhcp' });
    await submitRule(dns.a);
    const next = dns.staged[0].nextValue as Rule;
    expect(next.networkProfileId).toBe('np-corp');
    expect(next.effects?.dns?.action).toEqual({ type: 'server', serverId: 'builtin-netenv-dhcp' });
    expect(dns.staged[0].entityPath).toEqual(['dnsRules', dns.staged[0].entityPath[1]]);
  });
});

describe('Android traffic app conditions', () => {
  it.each(['and', 'or'] as const)('preserves one exact package group with %s between conditions', async (logic) => {
    const packages = ['org.Example.first', 'org.example.second'];
    const input = args({
      conds: [conditionDraft('processPath', packages), conditionDraft('domain', ['example.org'])],
      installedAndroidApps: new Set(packages),
      logic,
    });
    await submitRule(input.a);
    expect(input.staged[0].nextValue).toMatchObject({
      type: 'processPath',
      values: packages,
      conditions: [{ type: 'processPath', values: packages }, { type: 'domain', values: ['example.org'] }],
      combineMode: logic,
    });
  });

  it.each([
    { packages: [], domains: ['example.org'] },
    { packages: ['org.example.first'], domains: [] },
    { packages: ['org.notInstalled'], domains: ['example.org'] },
    { packages: ['/desktop/example'], domains: ['example.org'] },
    { packages: ['org.example.First'], domains: ['example.org'] },
  ])(
    'does not broaden an incomplete AND rule ($packages, $domains)',
    async ({ packages, domains }) => {
      const onValidationError = vi.fn();
      const input = args({
        conds: [conditionDraft('processPath', packages), conditionDraft('domain', domains)],
        installedAndroidApps: new Set(['org.example.first']),
        logic: 'and',
        onValidationError,
      });
      await submitRule(input.a);
      expect(input.staged).toHaveLength(0);
      expect(onValidationError).toHaveBeenCalledWith('cond');
    },
  );

  it('can keep a saved package when the installed app list is unavailable', async () => {
    const packages = [' org.Example.previouslyInstalled '];
    const saved: Rule = { ...base, type: 'processPath', values: packages };
    useAppStore.setState({ rules: [saved] });
    const draft = conditionDraft('processPath', packages);
    expect(selectedValueSet(draft)).toEqual(new Set(['org.Example.previouslyInstalled']));
    expect(toggleCondValueAt([draft], 0, 'org.Example.previouslyInstalled')[0].v).toBe('');
    const edit = args({
      base: saved,
      isEdit: true,
      conds: [draft],
      installedAndroidApps: new Set(),
    });
    await submitRule(edit.a);
    expect(edit.staged[0].nextValue).toMatchObject({ type: 'processPath', values: packages });
  });
});

describe('submitRule · validation location', () => {
  it('reports one deterministic destination when both name and conditions are empty', async () => {
    const onValidationError = vi.fn();
    const setErrName = vi.fn();
    const x = args({ name: '', conds: [{ t: 'domainSuffix', v: '' }], onValidationError, setErrName });
    await submitRule(x.a);
    expect(setErrName).toHaveBeenCalledWith(true);
    expect(onValidationError).toHaveBeenCalledOnce();
    expect(onValidationError).toHaveBeenCalledWith('basic');
    expect(x.staged).toHaveLength(0);
  });

  it('sends missing or malformed conditions to the condition group without staging a rule', async () => {
    for (const conds of [
      [{ t: 'domainSuffix' as const, v: '' }],
      [{ t: 'ipCidr' as const, v: '10.0.0.0/40' }],
    ]) {
      const onValidationError = vi.fn();
      const x = args({ conds, onValidationError });
      await submitRule(x.a);
      expect(onValidationError).toHaveBeenCalledOnce();
      expect(onValidationError).toHaveBeenCalledWith('cond');
      expect(x.staged).toHaveLength(0);
    }
  });

  it('does not invoke presentation callback on successful submission', async () => {
    const onValidationError = vi.fn();
    await submitRule(args({ onValidationError }).a);
    expect(onValidationError).not.toHaveBeenCalled();
  });

  it.each([['and', false], ['or', true]] as const)(
    'preserves an unchanged Android path when editing %s rules (staged: %s)',
    async (logic, stagingEnabled) => {
      ipc.update.mockClear();
      const path = { type: 'processPath', values: [' org.Example.app_2 '] } as const;
      const original = { ...path, values: [...path.values] };
      const readonlyDraft = { t: path.type, v: formatConditionValues(path.type, path.values) };
      const saved: Rule = {
        ...base,
        conditions: [{ type: base.type, values: base.values }, original],
        combineMode: 'and',
        effects: { route: { action: 'direct', enabled: false } },
      };
      useAppStore.setState({ rules: [saved] });
      const editedDomain = { t: 'domainSuffix', v: 'new.example' } as const;
      const inputs = {
        base: saved,
        isEdit: true,
        name: 'New name',
        logic,
        stagingEnabled,
        readOnlyConditions: new Map([[readonlyDraft, original]]),
      };
      const edit = args({ ...inputs, conds: [readonlyDraft, editedDomain] });
      await submitRule(edit.a);
      const next = expect.objectContaining({
        remarks: 'New name',
        combineMode: logic,
        conditions: [original, { type: 'domainSuffix', values: ['new.example'] }],
        effects: expect.objectContaining({
          route: expect.objectContaining({ enabled: false }),
        }),
      });
      if (stagingEnabled) expect(edit.staged[0].nextValue).toEqual(next);
      else expect(ipc.update).toHaveBeenCalledExactlyOnceWith(next, 'route', saved);

      ipc.update.mockClear();
      for (const conds of [
        [{ ...readonlyDraft, v: 'relative/path' }, editedDomain],
        [readonlyDraft, { t: 'ipCidr' as const, v: '10.0.0.0/40' }],
      ]) {
        const rejected = args({ ...inputs, conds, onValidationError: vi.fn() });
        await submitRule(rejected.a);
        expect(rejected.a.onValidationError).toHaveBeenCalledWith('cond');
        expect(rejected.staged).toHaveLength(0);
        expect(ipc.update).not.toHaveBeenCalled();
      }
    },
  );
});

describe('new rule position', () => {
  const existing = ['a', 'b', 'c'].map((id) => ({ ...base, id }));
  beforeEach(() => {
    const config = { routeRuleOrder: ['c', 'a', 'b'], dnsRuleOrder: ['c', 'a', 'b'],
      trafficRules: existing, dnsRules: existing } as UserConfig;
    useAppStore.setState({ rules: existing, dnsRules: existing, config });
    ipc.add.mockReset().mockResolvedValue({ id: 'native' });
  });

  it('scene default creates first atomically (no reorder transaction)', async () => {
    const x = args({ networkProfileId: 'np-corp', stagingEnabled: false, initialPlane: 'dns' });
    await submitRule(x.a);
    expect(ipc.add).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ networkProfileId: 'np-corp' }), 'dns', { kind: 'first' });
  });

  it('plain default omits placement and edits never alter placement', async () => {
    await submitRule(args({ stagingEnabled: false }).a);
    expect(ipc.add).toHaveBeenCalledExactlyOnceWith(expect.anything(), 'route', undefined);
    useAppStore.setState({ rules: [base] });
    const edit = args({ isEdit: true, base, placement: {kind:'first'} });
    await submitRule(edit.a);
    expect(edit.staged).toHaveLength(1);
    expect(ipc.add).toHaveBeenCalledTimes(1);
  });

  it.each([
    [undefined, ['new','c','a','b']],
    [{kind:'last'}, ['c','a','b','new']],
    [{kind:'before',ruleId:'a'}, ['c','new','a','b']],
  ] as const)('submits and undoes the rule and exact staged order together for %j', async (placement, order) => {
    const x = args({ networkProfileId: 'np-corp', placement });
    await submitRule(x.a);
    expect(x.staged).toHaveLength(2);
    expect(x.submitEdit).toHaveBeenCalledExactlyOnceWith(...x.staged);
    const id = (x.staged[0].nextValue as Rule).id;
    expect(x.staged[1]).toMatchObject({ entityPath: ['routeRuleOrder'], nextValue: order.map(k=>k==='new'?id:k) });
    for (const entry of x.staged) expect(revertEntry(x.staged, entry.id)).toEqual([]);
    expect(ipc.add).not.toHaveBeenCalled();
  });

  it('stale anchor after form open never stages the new rule', async () => {
    const x = args({ placement: {kind:'before',ruleId:'removed'}, onValidationError: vi.fn(), close: vi.fn() });
    await submitRule(x.a);
    expect(x.staged).toHaveLength(0);
    expect(x.a.close).not.toHaveBeenCalled();
    expect(x.a.onValidationError).toHaveBeenCalledWith('basic');
  });

  it('authoritative stale direct anchor refreshes without close and never retries as append', async () => {
    ipc.add.mockRejectedValue(new IpcError('rules_add', 'gone', 'RULE_CONFLICT'));
    const x = args({ placement: {kind:'before',ruleId:'a'}, stagingEnabled:false, close: vi.fn(), loadConfig: vi.fn() });
    await submitRule(x.a);
    expect(ipc.add).toHaveBeenCalledExactlyOnceWith(expect.anything(), 'route', {kind:'before',ruleId:'a'});
    expect(x.a.close).not.toHaveBeenCalled();
    expect(x.a.loadConfig).toHaveBeenCalledExactlyOnceWith(true);
  });
});

describe('submitRule process values', () => {
  it.each([
    ['processName', ['Desk Notes', 'Desk,Notes']],
    ['processPath', ['/fixture/Desk Notes', '/fixture/Desk,Notes']],
  ] as const)('preserves literal values on rename and candidate removal for %s', async (type, input) => {
    const values = [...input];
    const saved = { ...base, type, values, enabled: false };
    useAppStore.setState({ rules: [saved] });
    const conds = [conditionDraft(type, values)];
    const rename = args({ isEdit: true, base: saved, conds, name: 'Renamed' });
    await submitRule(rename.a);
    expect(rename.staged[0].nextValue).toMatchObject({ values, enabled: false, remarks: 'Renamed' });

    const remove = args({ isEdit: true, base: saved, conds: toggleCondValueAt(conds, 0, values[1]) });
    await submitRule(remove.a);
    expect(remove.staged[0].nextValue).toMatchObject({ values: [values[0]] });
  });
});

describe('submitRule typed regex values', () => {
  it.each(['route', 'dns'] as const)('submits and re-edits comma-bearing expressions without splitting in %s', async (initialPlane) => {
    const values = ['^[a,b]\\.example$', '^a{1,3}\\.example$', '^\\D+$'];
    const create = args({ initialPlane, conds: [{ t: 'domainRegex', v: values.join('\n') }] });
    await submitRule(create.a);
    const saved = create.staged[0].nextValue as Rule;
    expect(saved.values).toEqual(values);
    useAppStore.setState({ rules: [saved], dnsRules: [saved] });
    const edit = args({ initialPlane, isEdit: true, base: saved, conds: [{ t: 'domainRegex', v: formatConditionValues(saved.type, saved.values) }] });
    await submitRule(edit.a);
    expect((edit.staged[0].nextValue as Rule).values).toEqual(values);
  });
  it('keeps ordinary domain comma and newline behavior', async () => {
    const create = args({ conds: [{ t: 'domain', v: 'A.example, b.example\nc.example' }] });
    await submitRule(create.a);
    expect((create.staged[0].nextValue as Rule).values).toEqual(['A.example', 'b.example', 'c.example']);
  });
});

describe('submitRule · independent native Auto references', () => {
  it.each(['global', 'manual', 'mesh'])('persists %s without a synthetic node id', async (scope) => {
    const { a, staged } = args({ target: `auto:${scope}` });
    await submitRule(a);
    const rule = staged[0].nextValue as Rule;
    expect(rule.targetAutoSelect).toEqual({ scope });
    expect(rule.effects?.route?.targetAutoSelect).toEqual({ scope });
    expect(rule.targetServerId).toBeUndefined();
    expect(rule.effects?.route?.targetServerId).toBeUndefined();
  });
  it('keeps each subscription reference separate and restores a manual target on edit', async () => {
    for (const subscriptionId of ['A / 香港', 'D']) {
      const { a, staged } = args({ target: `auto:subscription:${encodeURIComponent(subscriptionId)}` });
      await submitRule(a);
      expect((staged[0].nextValue as Rule).targetAutoSelect).toEqual({ scope: 'subscription', subscriptionId });
    }
    const { a, staged } = args({ target: 'node:manual-node', isEdit: true, base: { ...base, targetAutoSelect: { scope: 'global' }, effects: { route: { action: 'proxy', targetAutoSelect: { scope: 'global' } } } } });
    useAppStore.setState({ rules: [a.base!] });
    await submitRule(a);
    const rule = staged[0].nextValue as Rule;
    expect(rule.targetServerId).toBe('manual-node');
    expect(rule.targetAutoSelect).toBeUndefined();
    expect(rule.effects?.route?.targetAutoSelect).toBeUndefined();
  });
});

describe('rule editor original entity admission', () => {
  it.each([true, false])('refuses changed or removed edits without creating/replacing (staged=%s)', async stagingEnabled => {
    for (const rules of [[], [{ ...base, remarks: 'changed elsewhere' }]]) {
      useAppStore.setState({ rules });
      ipc.add.mockClear();
      const x = args({ isEdit: true, base, stagingEnabled });
      await submitRule(x.a);
      expect(x.staged).toEqual([]);
      expect(ipc.add).not.toHaveBeenCalled();
    }
  });
  it('missing initial edit never turns into creation', async () => {
    const x = args({ isEdit: true, base: undefined });
    ipc.add.mockClear();
    await submitRule(x.a);
    expect(x.staged).toEqual([]);
    expect(ipc.add).not.toHaveBeenCalled();
  });
  it('unrelated entity changes do not invalidate this edit', async () => {
    useAppStore.setState({ rules: [base, { ...base, id: 'other', remarks: 'changed' }] });
    const x = args({ isEdit: true, base });
    await submitRule(x.a);
    expect(x.staged).toHaveLength(1);
  });
});

 it('direct edit passes the original entity to native CAS', async () => {
   ipc.update.mockResolvedValue(undefined);
   const { a } = args({ isEdit: true, base, stagingEnabled: false });
   await submitRule(a);
   expect(ipc.update).toHaveBeenLastCalledWith(expect.objectContaining({ id: base.id }), 'route', base);
 });


describe('authoritative regex admission before staged or direct save', () => {
  it.each(['[', '(', '*', '\\'])('rejects native invalid syntax verdict for %s before staging', async pattern => {
    ipc.validateRegex.mockResolvedValueOnce([false]);
    const request = args({ conds: [{ t: 'domainRegex', v: pattern }] });
    await submitRule(request.a);
    expect(ipc.validateRegex).toHaveBeenLastCalledWith([pattern]);
    expect(request.staged).toHaveLength(0);
  });
  it('preserves a valid Go expression even when matching preview would be unknown', async () => {
    const pattern = String.raw`\Q[a]+\E`;
    ipc.validateRegex.mockResolvedValueOnce([true]);
    const request = args({ conds: [{ t: 'domainRegex', v: pattern }] });
    await submitRule(request.a);
    expect((request.staged[0].nextValue as Rule).values).toEqual([pattern]);
  });
  it('cannot stage after input ownership expires during native admission', async () => {
    let resolve!: (values: boolean[]) => void;
    ipc.validateRegex.mockImplementationOnce(() => new Promise<boolean[]>(done => { resolve = done; }));
    let current = true;
    const request = args({ conds: [{ t: 'domainRegex', v: 'example' }], isCurrent: () => current });
    const operation = submitRule(request.a);
    current = false;
    resolve([true]);
    await operation;
    expect(request.staged).toHaveLength(0);
  });
  it('rejects a missing native verdict instead of treating it as success', async () => {
    ipc.validateRegex.mockResolvedValueOnce([]);
    const request = args({ conds: [{ t: 'domainRegex', v: 'example' }] });
    await submitRule(request.a);
    expect(request.staged).toHaveLength(0);
  });
});

it('independent: reports a dispatched write failure even after input ownership changes', async () => {
  const { toast } = await import('@/lib/error-handler');
  vi.mocked(toast.error).mockClear();
  let reject!: (e: Error) => void;
  ipc.add.mockImplementationOnce(() => new Promise((_resolve, no) => { reject = no; }));
  let current = true;
  const request = args({ stagingEnabled: false, isCurrent: () => current });
  const operation = submitRule(request.a);
  expect(ipc.add).toHaveBeenCalled();
  current = false; // still-mounted editable form changed while native write is in flight
  reject(new Error('DISK_WRITE_FAILED'));
  await operation;
  expect(toast.error).toHaveBeenCalled();
});

it('independent: does not use pre-await direct route after the core starts', async () => {
  let resolve!: (v: boolean[]) => void;
  ipc.validateRegex.mockImplementationOnce(() => new Promise<boolean[]>(yes => { resolve = yes; }));
  ipc.add.mockClear().mockResolvedValue({ id: 'new' });
  useStagedConfigStore.setState({ enabled: true, entries: [] });
  useAppStore.setState({ proxyStarting: false, proxyStopping: false, proxyStatus: undefined });
  const request = args({ stagingEnabled: false, conds: [{ t: 'domainRegex', v: 'example' }] });
  const operation = submitRule(request.a);
  useAppStore.setState({ proxyStarting: true });
  resolve([true]);
  await operation;
  expect(ipc.add).not.toHaveBeenCalled();
});

it('rechecks the feature switch during regex validation while the renderer reports stopped', async () => {
  let resolve!: (v: boolean[]) => void;
  ipc.validateRegex.mockImplementationOnce(() => new Promise<boolean[]>(yes => { resolve = yes; }));
  ipc.add.mockClear();
  useStagedConfigStore.setState({ enabled: false, entries: [] });
  useAppStore.setState({ proxyStarting: false, proxyStopping: false, proxyStatus: { running: false } });
  const close = vi.fn();
  const request = args({ stagingEnabled: false, conds: [{ t: 'domainRegex', v: 'example' }], close });
  const operation = submitRule(request.a);
  useStagedConfigStore.setState({ enabled: true });
  resolve([true]);
  await operation;
  expect(ipc.add).not.toHaveBeenCalled();
  expect(request.staged).toHaveLength(1);
  expect(close).toHaveBeenCalledExactlyOnceWith('submitted');
});
it('unavailable syntax is actionable and distinct from invalid', async () => {
  const { toast } = await import('@/lib/error-handler');
  vi.mocked(toast.error).mockClear();
  ipc.validateRegex.mockResolvedValueOnce([null]);
  const request = args({ conds: [{ t: 'domainRegex', v: 'example' }] });
  await submitRule(request.a);
  expect(request.staged).toHaveLength(0);
  expect(toast.error).toHaveBeenCalledWith('rules.syntaxUnavailable');
});
it('unchanged legacy expression does not require a checker for metadata editing', async () => {
  const saved = { ...base, type: 'domainRegex' as const, values: [String.raw`\p{ASCII}`] };
  useAppStore.setState({ rules: [saved] });
  ipc.validateRegex.mockClear();
  const request = args({ isEdit: true, base: saved, name: 'new label', conds: [{ t: 'domainRegex', v: saved.values[0] }] });
  await submitRule(request.a);
  expect(ipc.validateRegex).not.toHaveBeenCalled();
  expect((request.staged[0].nextValue as Rule).values).toEqual(saved.values);
});

it('preserves an unchanged 1025-byte legacy expression when renaming', async () => {
  const saved = { ...base, type: 'domainRegex' as const, values: ['a'.repeat(1025)] };
  useAppStore.setState({ rules: [saved] });
  ipc.validateRegex.mockClear();
  const request = args({ isEdit: true, base: saved, name: 'new label', conds: [{ t: 'domainRegex', v: saved.values[0] }] });
  await submitRule(request.a);
  expect(ipc.validateRegex).not.toHaveBeenCalled();
  expect(request.staged).toHaveLength(1);
  expect((request.staged[0].nextValue as Rule).values).toEqual(saved.values);
});
it.each([false, true])('rejects a new oversized expression before checking (edit=%s)', async isEdit => {
  ipc.validateRegex.mockClear();
  const request = args({ isEdit, base: isEdit ? base : undefined, conds: [{ t: 'domainRegex', v: 'a'.repeat(1025) }] });
  await submitRule(request.a);
  expect(ipc.validateRegex).not.toHaveBeenCalled();
  expect(request.staged).toHaveLength(0);
});
