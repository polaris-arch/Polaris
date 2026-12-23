import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { SavedRuntimeApply } from '@/store/staged-config-store';
import type { NativeRetirementDebt, PendingApplyResult, PendingNodeChanges } from '@/contracts/types';
import type { ApplyState } from './pending-bar-logic';
import { RestartApplyDialog } from '@/components/dialogs/RestartApplyDialog';

// Render the actual desktop handlers and shared observers in the existing node suite.
const h = vi.hoisted(() => ({
  states: [] as unknown[], refs: [] as Array<{ current: unknown }>,
  stateIndex: 0, refIndex: 0, effectIndex: 0,
  effects: [] as Array<{ deps?: readonly unknown[]; cleanup?: () => void }>,
  pendingEffects: [] as Array<() => void>,
  applyNow: vi.fn(), freshApply: vi.fn(), hostRead: vi.fn(), coreRead: vi.fn(), nativeRead: vi.fn(),
  retryPersistence: vi.fn(), pendingRead: vi.fn(), cancelImpact: vi.fn(), cancelRestart: vi.fn(), runtimeLevel: vi.fn(),
  savedRuntimeApply: null as SavedRuntimeApply | null,
  completedSaveRevision: undefined as number | undefined,
  baseVersion: undefined as string | undefined,
  armed: null as string | null, revertSaved: vi.fn(),
  lifecycleReady: vi.fn(), offLifecycle: vi.fn(), statusRead: vi.fn(),
  app: {
    pendingChanges: { added: ['node'], modified: [] as string[], removed: [] as string[], restartDeferred: false } as PendingNodeChanges,
    proxyStatus: { running: true, mainGeneration: 7 }, config: null as Record<string, unknown> | null,
    nativeRetirementEndedBeforeGeneration: 0, confirmNativeRetirementEnd: vi.fn(),
    servers: [] as Array<{ id: string; name: string }>, refreshPendingChanges: vi.fn(),
    applyRequested: null as { savedRevision: number; generation: number; intent: number } | null, setApplyRequested: vi.fn(),
  },
}));
vi.mock('react', async original => {
  const trackEffect = (effect: () => void | (() => void), deps?: readonly unknown[]) => {
    const i = h.effectIndex++, previous = h.effects[i];
    if (previous && deps && previous.deps && deps.length === previous.deps.length
      && deps.every((value, j) => Object.is(value, previous.deps![j]))) return;
    h.pendingEffects.push(() => {
      previous?.cleanup?.();
      const cleanup = effect();
      h.effects[i] = { deps: deps?.slice(), cleanup: cleanup || undefined };
    });
  };
  return {
    ...await original<typeof import('react')>(),
    useState: (initial: unknown) => {
      const i = h.stateIndex++;
      if (!(i in h.states)) h.states[i] = typeof initial === 'function' ? initial() : initial;
      return [h.states[i], (next: unknown) => { h.states[i] = typeof next === 'function' ? next(h.states[i]) : next; }];
    },
    useRef: (initial: unknown) => h.refs[h.refIndex++] ??= { current: initial },
    useEffect: trackEffect,
    useLayoutEffect: trackEffect,
  };
});
vi.mock('react-i18next', async (importOriginal) => {
  const { default: { home, logs } } = await import('@/i18n/locales/en-US.json');
  const messages: Record<string, string> = {
    'home.pendingSavedChanges': home.pendingSavedChanges,
    'home.pendingReconnectScheduled': home.pendingReconnectScheduled,
    'home.pendingSavedLogLevel': home.pendingSavedLogLevel,
    'home.pendingSavedLogLevelActive': home.pendingSavedLogLevelActive,
    'home.pendingSavedMoreChanges': home.pendingSavedMoreChanges,
    'home.pendingApplyFailedReason': 'home.pendingApplyFailedReason {{reason}}',
    'home.pendingSavedApplyRejected': home.pendingSavedApplyRejected,
    'home.pendingApplyPreparationFailed': home.pendingApplyPreparationFailed,
    'logs.currentLevel': logs.currentLevel,
  };
  const t = (key: string, values?: Record<string, string | number>) =>
    messages[key]?.replace(/{{(\w+)}}/g, (_, field: string) => String(values?.[field])) ?? key;
  return { ...await importOriginal<typeof import('react-i18next')>(), useTranslation: () => ({ t }) };
});
vi.mock('@/lib/confirm-twice', () => ({
  useConfirmTwice: () => ({
    armed: h.armed,
    confirmTwice: (key: string, action: () => void) => {
      if (h.armed === key) { h.armed = null; action(); }
      else h.armed = key;
    },
  }),
}));
vi.mock('@/components/dialogs/StagedConflictDialog', () => ({ StagedConflictDialog: () => null }));
vi.mock('@/components/dialogs/RestartApplyDialog', () => ({ RestartApplyDialog: () => null }));
vi.mock('@/components/dialogs/ImpactApplyDialog', () => ({ ImpactApplyDialog: () => null }));
vi.mock('@/ipc', () => ({ api: { proxy: {
  onLifecycleReady: h.lifecycleReady, applyPendingChanges: h.freshApply,
  runtimeHostEffectStatus: h.hostRead, runtimeApplyStatus: h.coreRead,
  runtimeNativeRetirementStatus: h.nativeRead,
  retryRuntimePersistence: h.retryPersistence, getPendingChanges: h.pendingRead,
  cancelRuntimeImpact: h.cancelImpact, cancelRuntimeRestart: h.cancelRestart, getStatus: h.statusRead,
  revertSavedSettings: h.revertSaved,
}, logs: { runtimeLevel: h.runtimeLevel } } }));
vi.mock('@/store/app-store', () => ({
  normalizePendingChanges: (pending: unknown) => pending,
  useAppStore: Object.assign((select: (state: typeof h.app) => unknown) => select(h.app), { getState: () => h.app }),
}));
vi.mock('@/store/staged-config-store', async () => {
  const { withConfigWriteLock } = await import('@/lib/config-write-lock');
  const state = { entries: [], saveStatus: 'idle', conflict: null, applyNow: h.applyNow,
    get savedRuntimeApply() { return h.savedRuntimeApply; },
    get completedSaveRevision() { return h.completedSaveRevision; },
    get baseVersion() { return h.baseVersion; } };
  return { dispatchSavedApply: async <T,>(invoke: () => Promise<T>, onDispatch: (value: PendingApplyResult | null) => boolean) => {
    const admitted = await withConfigWriteLock(async () => onDispatch(h.savedRuntimeApply) ? { reply: invoke() } : undefined);
    return admitted?.reply;
  }, useStagedConfigStore: Object.assign((select: (value: typeof state) => unknown) => select(state), {
    getState: () => state,
    setState: ({ savedRuntimeApply }: { savedRuntimeApply: SavedRuntimeApply | null }) => { h.savedRuntimeApply = savedRuntimeApply; },
  }) };
});
vi.mock('@/lib/error-handler', () => ({ toast: { info: vi.fn(), error: vi.fn(), warning: vi.fn(), success: vi.fn() } }));

import PendingChangesBar from './PendingChangesBar';
import { ImpactApplyDialog } from '@/components/dialogs/ImpactApplyDialog';
import { toast } from '@/lib/error-handler';
import { withConfigWriteLock } from '@/lib/config-write-lock';

type Props = { children?: ReactNode; className?: string; onClick?: () => void; disabled?: boolean; onConfirm?: () => void };
function elements(node: ReactNode): ReactElement<Props>[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!isValidElement<Props>(node)) return [];
  return [node, ...elements(node.props.children)];
}
function text(node: ReactNode): string {
  if (Array.isArray(node)) return node.map(text).join('');
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  return isValidElement<Props>(node) ? text(node.props.children) : '';
}
function renderBar(): ReactElement | null {
  h.stateIndex = h.refIndex = h.effectIndex = 0;
  const tree = PendingChangesBar();
  h.pendingEffects.splice(0).forEach(run => run());
  return tree;
}
function button(label: string): ReactElement<Props> {
  const found = elements(renderBar()).find(e => e.type === 'button' && text(e.props.children) === label);
  expect(found, label).toBeDefined();
  return found!;
}
function click(label: string): void {
  const found = button(label);
  expect(found.props.disabled).not.toBe(true);
  found.props.onClick!();
}
function markup(): string { return renderToStaticMarkup(renderBar()); }
function unmount(): void {
  h.effects.forEach(effect => effect.cleanup?.());
  h.effects = []; h.pendingEffects = [];
}
async function microtasks(): Promise<void> { for (let i = 0; i < 10; i++) await Promise.resolve(); }

const effect = { preview: { kind: 'systemProxy' as const, scopeDigest: 'scope', beforeDigest: 'before', targetDigest: 'target' },
  outcome: 'applied' as const, receiptId: 'physical-receipt', cleanupPending: false, retryable: false, reasonCode: null };
function owned(status: PendingApplyResult['status']): PendingApplyResult {
  return { ok: true, status, hostExecutionId: 'host-only', runtimeGeneration: 7,
    selectionIntentGeneration: 9, coreState: 'unchanged', configurationDurable: true };
}
async function begin(result: PendingApplyResult): Promise<void> {
  h.applyNow.mockResolvedValueOnce({ ...result, saved: true });
  click('home.pendingApplyBtn');
  await vi.waitFor(() => expect((h.states[0] as ApplyState).host?.executionId).toBe('host-only'));
  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: false };
  vi.useFakeTimers();
  renderBar();
}

beforeEach(() => {
  unmount(); vi.resetAllMocks(); h.states = []; h.refs = [];
  h.armed = null;
  h.savedRuntimeApply = null;
  h.completedSaveRevision = undefined;
  h.baseVersion = undefined;
  h.app.config = null;
  h.app.nativeRetirementEndedBeforeGeneration = 0;
  h.app.pendingChanges = { added: ['node'], modified: [], removed: [], restartDeferred: false };
  h.app.proxyStatus = { running: true, mainGeneration: 7 };
  h.app.applyRequested = null;
  h.app.refreshPendingChanges.mockImplementation(async (ownerIsCurrent: () => boolean) => {
    try {
      const pending = await h.pendingRead();
      if (ownerIsCurrent()) h.app.pendingChanges = pending;
      return true;
    } catch {
      return false;
    }
  });
  h.pendingRead.mockImplementation(async () => h.app.pendingChanges);
  h.lifecycleReady.mockResolvedValue(h.offLifecycle);
  h.statusRead.mockImplementation(async () => h.app.proxyStatus);
  h.cancelImpact.mockResolvedValue({ ok: true, status: 'cancelled' });
  h.cancelRestart.mockResolvedValue({ ok: true, status: 'cancelled' });
  h.coreRead.mockRejectedValue(new Error('Core status unavailable'));
  h.nativeRead.mockRejectedValue(new Error('Native-only status unavailable'));
  h.hostRead.mockRejectedValue(new Error('Host status unavailable'));
});
afterEach(() => { unmount(); if (vi.isFakeTimers()) vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); });

it('announces a scheduled reconnect only for the current Save and never claims completion', () => {
  h.completedSaveRevision = 1;
  h.baseVersion = 'saved-config';
  const receipt: SavedRuntimeApply = { ok: true, status: 'applied', autoRebuilt: true, applyId: 2,
    runtimeGeneration: 7, selectionIntentGeneration: 9, saveRevision: 1, configVersion: 'saved-config' };
  h.savedRuntimeApply = receipt;
  renderBar();
  h.savedRuntimeApply = { ...receipt, runtimeGeneration: 6 };
  renderBar();
  expect(toast.info).toHaveBeenCalledExactlyOnceWith('Reconnect scheduled');
  expect(toast.success).not.toHaveBeenCalled();
});

it.each([
  [7, 'committed', 'debug', 'Current core log level is DEBUG'],
  [7, 'unchanged', 'warn', 'Log level saved as DEBUG'],
  [6, 'committed', 'debug', null],
] as const)('requires the current Core log readback for Save generation %i, %s receipt, level %s', async (generation, coreState, level, notice) => {
  h.runtimeLevel.mockResolvedValueOnce({ level, reason: null });
  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: false };
  h.savedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'save-hot',
    runtimeGeneration: generation, selectionIntentGeneration: 3, coreState, configurationDurable: true, changes: [{ label: 'Log level submitted', logLevel: 'DEBUG' }] };
  expect(renderBar()).toBeNull();
  expect(renderBar()).toBeNull();
  await microtasks();
  if (notice) {
    expect(h.runtimeLevel).toHaveBeenCalledOnce();
    expect(toast.success).toHaveBeenCalledExactlyOnceWith(notice);
  } else {
    expect(h.runtimeLevel).not.toHaveBeenCalled();
    expect(toast.success).not.toHaveBeenCalled();
  }
  expect(h.applyNow).not.toHaveBeenCalled();
});

it('names saved rule remarks and disabled rules in a batch without claiming they took effect', () => {
  h.savedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'mixed-save',
    runtimeGeneration: 7, selectionIntentGeneration: 3, coreState: 'committed', configurationDurable: true,
    changes: [{ label: 'Edit remarks on Example' }, { label: 'Edit disabled rule Old' },
      { label: 'Log level submitted', logLevel: 'DEBUG' }] };
  renderBar();
  expect(toast.success).toHaveBeenCalledExactlyOnceWith('Edit remarks on Example · Edit disabled rule Old · Log Level DEBUG saved');
  expect(h.runtimeLevel).not.toHaveBeenCalled();
});

it.each(['deadline', 'newer Save'] as const)('bounds the log notice and drops late readback after %s', async (completion) => {
  vi.useFakeTimers();
  h.completedSaveRevision = 1;
  h.baseVersion = 'original-config';
  const original: SavedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'log-save',
    runtimeGeneration: 7, selectionIntentGeneration: 3, coreState: 'committed', configurationDurable: true,
    saveRevision: 1, configVersion: 'original-config', changes: [{ label: 'Log level submitted', logLevel: 'DEBUG' }] };
  let finishRead!: (level: { level: string; reason: null }) => void;
  h.runtimeLevel.mockImplementationOnce(() => new Promise(resolve => { finishRead = resolve; }));
  h.savedRuntimeApply = original;
  renderBar();
  expect(h.runtimeLevel).toHaveBeenCalledOnce();
  expect(toast.success).not.toHaveBeenCalled();
  if (completion === 'newer Save') {
    h.completedSaveRevision = 2;
    h.baseVersion = 'latest-config';
    h.savedRuntimeApply = { ...original, transactionId: 'newer-save', saveRevision: 2, configVersion: 'latest-config',
      changes: [{ label: 'Add rule Latest' }] };
    renderBar();
  } else {
    await vi.advanceTimersByTimeAsync(1000);
  }
  finishRead({ level: 'debug', reason: null });
  await microtasks();
  expect(toast.success).toHaveBeenCalledExactlyOnceWith(completion === 'deadline' ? 'Log level saved as DEBUG' : 'Add rule Latest saved');
});

it('retains an ahead-of-status Save and replaces an earlier explicit failure after readback', () => {
  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: false };
  h.states[0] = { phase: 'failed', reason: 'earlier explicit failure', mainGeneration: 7 } satisfies ApplyState;
  h.savedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'save-next',
    runtimeGeneration: 8, selectionIntentGeneration: 4, coreState: 'committed', configurationDurable: true, changes: [{ label: 'Delete rule Example' }] };
  expect(markup()).toContain('home.pendingApplyFailedReason');
  expect(h.savedRuntimeApply?.transactionId).toBe('save-next');
  expect(toast.success).not.toHaveBeenCalled();
  h.app.proxyStatus = { running: true, mainGeneration: 8 };
  renderBar();
  expect(renderBar()).toBeNull();
  expect(h.states[0]).toMatchObject({ phase: 'idle', reason: null, mainGeneration: 8 });
  expect(toast.success).toHaveBeenCalledExactlyOnceWith('Delete rule Example saved');
});

it.each(['hotApplied', 'applied'] as const)('keeps a newer explicit %s while an older Save is queued', async (status) => {
  let finish!: (result: PendingApplyResult & { saved: boolean }) => void;
  h.applyNow.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click('home.pendingApplyBtn');
  await microtasks();
  h.savedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'older-save',
    runtimeGeneration: 7, selectionIntentGeneration: status === 'applied' ? 10 : 8,
    coreState: 'committed', configurationDurable: true, changes: [{ label: 'Rule change from Save' }] };
  renderBar();
  expect(h.savedRuntimeApply.transactionId).toBe('older-save');
  finish(status === 'applied' ? { ok: true, status, saved: true, applyId: 35 }
    : { ok: true, status, saved: true, transactionId: 'newer-explicit', runtimeGeneration: 7,
      selectionIntentGeneration: 9, coreState: 'committed', configurationDurable: true });
  await microtasks();
  renderBar();
  if (status === 'applied') {
    expect(h.states[0]).toMatchObject({ phase: 'applying', applyId: 35 });
    expect(h.savedRuntimeApply?.transactionId).toBe('older-save');
    expect(toast.success).not.toHaveBeenCalled();
    const listener = h.lifecycleReady.mock.calls[0][0] as (event: unknown) => void;
    listener({ kind: 'restart', phase: 'failed', terminal: true, applyId: 35, mainGeneration: 8 });
    await microtasks();
    expect(h.app.proxyStatus.mainGeneration).toBe(7);
    expect(markup()).toContain('home.pendingApplyFailed');
    expect(h.states[0]).toMatchObject({ phase: 'failed', mainGeneration: 8 });
    expect(h.savedRuntimeApply).toBeNull();
    expect(toast.success).not.toHaveBeenCalled();
    h.savedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'future-save',
      runtimeGeneration: 9, selectionIntentGeneration: 11, coreState: 'committed', configurationDurable: true, changes: [{ label: 'Clone node Copy' }, { label: 'Edit app policy Mail · Direct' }, { label: 'Edit rule Example' }, { label: 'Delete rule Old' }] };
    renderBar();
    expect(h.savedRuntimeApply?.transactionId).toBe('future-save');
    h.app.proxyStatus = { running: true, mainGeneration: 9 };
    renderBar();
    expect(h.savedRuntimeApply).toBeNull();
    expect(h.states[0]).toMatchObject({ phase: 'idle', mainGeneration: 9 });
    expect(toast.success).toHaveBeenCalledExactlyOnceWith('Clone node Copy · Edit app policy Mail · Direct · Edit rule Example and 1 more saved');
  } else {
    expect(h.states[0]).toMatchObject({ phase: 'idle', transactionId: 'newer-explicit' });
    expect(h.savedRuntimeApply).toBeNull();
    expect(toast.success).not.toHaveBeenCalled();
  }
});

it('keeps polling a superseded Save owner without offering a persistence replay', async () => {
  vi.useFakeTimers();
  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: true };
  h.savedRuntimeApply = { ok: true, status: 'hotDurabilityPending', transactionId: 'save-core',
    runtimeGeneration: 7, selectionIntentGeneration: 9, coreState: 'committed', configurationDurable: false,
    changes: [{ label: 'Rule change still awaiting recovery' }] };
  renderBar();
  expect(button('home.pendingRetryPersistenceBtn').props.disabled).not.toBe(true);
  h.coreRead.mockResolvedValue({ ok: false, status: 'unconfirmed', transactionId: 'save-core', runtimeGeneration: 7,
    selectionIntentGeneration: 9, configurationDurable: false, persistenceRetryable: false });
  await vi.advanceTimersByTimeAsync(2000);
  expect(markup()).toContain('home.pendingHotDurabilityPending');
  expect(markup()).not.toContain('home.pendingRetryPersistenceBtn');
  await vi.advanceTimersByTimeAsync(2000);
  expect(h.coreRead.mock.calls).toEqual([['save-core'], ['save-core']]);
  expect(h.retryPersistence).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
});

it.each(['hotDurabilityPending', 'unconfirmed', 'newer disk-only Save', 'external edit'] as const)(
  'attributes a delayed Core commit only to the still-current Save (%s)', async (initial) => {
    vi.useFakeTimers();
    h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: true };
    h.completedSaveRevision = 1;
    h.baseVersion = 'saved-config';
    const owner = { transactionId: 'save-A', runtimeGeneration: 7, selectionIntentGeneration: 9 };
    h.savedRuntimeApply = { ...owner, ok: false, configurationDurable: false,
      status: initial === 'unconfirmed' ? initial : 'hotDurabilityPending',
      saveRevision: 1, configVersion: 'saved-config', changes: [{ label: 'Log level draft', logLevel: 'DEBUG' }] };
    const terminal: PendingApplyResult = { ...owner, ok: true, status: 'hotApplied', coreState: 'committed', configurationDurable: true };
    h.runtimeLevel.mockResolvedValueOnce({ level: 'debug', reason: null });
    h.coreRead.mockResolvedValueOnce({ ...terminal, selectionIntentGeneration: 10 }).mockResolvedValue(terminal);
    renderBar();
    renderBar();
    await vi.advanceTimersByTimeAsync(2000);
    expect(toast.success).not.toHaveBeenCalled();
    if (initial === 'newer disk-only Save') h.completedSaveRevision = 3; // A → B → A keeps the canonical config version.
    if (initial === 'external edit') h.baseVersion = 'external-config';
    await vi.advanceTimersByTimeAsync(2000);
    renderBar();
    await vi.advanceTimersByTimeAsync(4000);
    expect(h.coreRead.mock.calls).toEqual([['save-A'], ['save-A']]);
    if (initial === 'hotDurabilityPending' || initial === 'unconfirmed') {
      expect(h.runtimeLevel).toHaveBeenCalledOnce();
      expect(toast.success).toHaveBeenCalledExactlyOnceWith('Current core log level is DEBUG');
    } else {
      expect(h.runtimeLevel).not.toHaveBeenCalled();
      expect(toast.success).not.toHaveBeenCalled();
    }
  },
);

it('shows the original named Save once when persistence retry and polling both confirm it', async () => {
  vi.useFakeTimers();
  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: true };
  const owner = { transactionId: 'save-retry', runtimeGeneration: 7, selectionIntentGeneration: 9 };
  h.savedRuntimeApply = { ...owner, ok: true, status: 'hotDurabilityPending', coreState: 'committed', configurationDurable: false,
    changes: [{ label: 'Delete rule Example' }] };
  let finishRetry!: (result: PendingApplyResult) => void;
  h.retryPersistence.mockImplementationOnce(() => new Promise(resolve => { finishRetry = resolve; }));
  const terminal: PendingApplyResult = { ...owner, ok: true, status: 'hotApplied', coreState: 'committed', configurationDurable: true };
  h.coreRead.mockResolvedValueOnce(terminal);
  renderBar();
  click('home.pendingRetryPersistenceBtn');
  await microtasks();
  expect(h.retryPersistence).toHaveBeenCalledExactlyOnceWith('save-retry');
  await vi.advanceTimersByTimeAsync(2000);
  expect(h.coreRead).toHaveBeenCalledExactlyOnceWith('save-retry');
  finishRetry(terminal);
  await microtasks();
  expect(toast.success).toHaveBeenCalledExactlyOnceWith('Delete rule Example saved');
});

it('finishes persistence recovery while runtime publication remains unconfirmed', async () => {
  vi.useFakeTimers();
  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: true };
  const owner = { transactionId: 'save-unconfirmed', runtimeGeneration: 7, selectionIntentGeneration: 9 };
  h.savedRuntimeApply = { ...owner, ok: true, status: 'hotDurabilityPending',
    coreState: 'committed', configurationDurable: false, changes: [{ label: 'Change exit node' }] };
  h.coreRead.mockResolvedValueOnce({ ...owner, ok: false, status: 'unconfirmed',
    coreState: 'committed', configurationDurable: true, pendingApply: true,
    reasons: [{ code: 'RUNTIME_PUBLICATION_UNCONFIRMED', path: 'runtime' }] });
  renderBar();
  button('home.pendingRetryPersistenceBtn');
  await vi.advanceTimersByTimeAsync(6000);
  expect(h.coreRead).toHaveBeenCalledExactlyOnceWith(owner.transactionId);
  expect(h.states[0]).toMatchObject({ phase: 'failed', configurationDurable: true, reconciling: false });
  expect((h.states[0] as ApplyState).coreRecovery).toBeUndefined();
  expect(markup()).toContain('home.pendingApplyFailedReason');
  button('home.pendingRetryBtn');
  expect(markup()).not.toContain('home.pendingRetryPersistenceBtn');
  expect(toast.success).not.toHaveBeenCalled();
});

it('keeps a deferred Apply pending until the native pending snapshot clears', async () => {
  h.applyNow.mockResolvedValueOnce({ saved: true, status: 'deferred', pendingApply: true,
    reasons: [{ code: 'tailscaleRetirementPending', path: 'endpoints.tailscale.node' }] });
  click('home.pendingApplyBtn');
  await microtasks();
  expect(markup()).toContain('home.pendingBarTitle');
  expect(markup()).not.toContain('home.pendingApplyFailed');

  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: false };
  expect(renderBar()).toBeNull();
  expect(h.applyNow).toHaveBeenCalledTimes(1);
  expect(h.coreRead).not.toHaveBeenCalled();
  expect(toast.success).not.toHaveBeenCalled();
  expect(toast.error).not.toHaveBeenCalled();
});

it.each([
  ['restart', 'ready', 8],
  ['restart', 'failed', 8],
  ['stop', 'stopped', undefined],
] as const)('cannot settle an Apply from a late %s/%s below the real Core readback', async (kind, phase, applyId) => {
  h.applyNow.mockResolvedValueOnce({ saved: true, ok: true, status: 'applied', applyId: 8, runtimeGeneration: 7 });
  click('home.pendingApplyBtn');
  await microtasks();
  const listener = h.lifecycleReady.mock.calls[0][0] as (event: unknown) => void;
  h.app.proxyStatus = { running: true, mainGeneration: 9 };
  listener({ kind, phase, terminal: true, applyId, mainGeneration: 8 });
  await microtasks();
  expect(h.states[0]).toMatchObject({ phase: 'applying', applyId: 8 });
  // An older asynchronous status read cannot lower the per-request floor.
  h.app.proxyStatus = { running: true, mainGeneration: 8 };
  listener({ kind, phase, terminal: true, applyId, mainGeneration: 8 });
  await microtasks();
  expect(h.states[0]).toMatchObject({ phase: 'applying', applyId: 8 });
  expect(toast.success).not.toHaveBeenCalled();
});

it.each([
  ['restart', 'ready', 8],
  ['restart', 'failed', 8],
  ['stop', 'stopped', undefined],
] as const)('rechecks buffered %s/%s against Core readback before replay', async (kind, phase, applyId) => {
  let complete!: (receipt: PendingApplyResult & { saved: boolean }) => void;
  h.applyNow.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
  click('home.pendingApplyBtn');
  await microtasks();
  const listener = h.lifecycleReady.mock.calls[0][0] as (event: unknown) => void;
  listener({ kind, phase, terminal: true, applyId, mainGeneration: 8 });
  h.app.proxyStatus = { running: true, mainGeneration: 9 };
  complete({ saved: true, ok: true, status: 'applied', applyId: 8, runtimeGeneration: 7 });
  await microtasks();
  expect(h.states[0]).toMatchObject({ phase: 'applying', applyId: 8 });
  expect(toast.success).not.toHaveBeenCalled();
});

it('keeps route work pending after the attributed restart reaches ready', async () => {
  h.applyNow.mockResolvedValueOnce({ saved: true, ok: true, status: 'applied', applyId: 8, runtimeGeneration: 7 });
  click('home.pendingApplyBtn');
  await microtasks();
  expect(h.states[0]).toMatchObject({ phase: 'applying', applyId: 8 });

  h.app.pendingChanges = { added: [], modified: [], removed: [], restartDeferred: true };
  h.app.proxyStatus = { running: true, mainGeneration: 8 };
  const listener = h.lifecycleReady.mock.calls[0][0] as (event: unknown) => void;
  listener({ kind: 'restart', phase: 'ready', terminal: true, applyId: 8, mainGeneration: 8 });
  await microtasks();
  expect(markup()).toContain('home.pendingBarConfigOnly');
  button('home.pendingApplyBtn');
  expect(toast.success).not.toHaveBeenCalled();
});

it('keeps explicit ownership over a previously queued Save with the same selector intent', async () => {
  h.app.proxyStatus = { running: true, mainGeneration: 6 };
  h.savedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'queued-save',
    runtimeGeneration: 7, selectionIntentGeneration: 9, coreState: 'committed', configurationDurable: true, changes: [{ label: 'Rule change from Save' }] };
  h.applyNow.mockResolvedValueOnce({ ok: true, saved: true, status: 'hotApplied', transactionId: 'new-explicit',
    runtimeGeneration: 7, selectionIntentGeneration: 9, coreState: 'committed', configurationDurable: true });
  click('home.pendingApplyBtn');
  await microtasks();
  h.app.proxyStatus = { running: true, mainGeneration: 7 };
  renderBar();
  expect(h.states[0]).toMatchObject({ phase: 'idle', transactionId: 'new-explicit' });
  expect(h.savedRuntimeApply).toBeNull();
  expect(toast.success).not.toHaveBeenCalled();
});

it('attributes a Save already in flight before external Apply dispatches', async () => {
  let finishSave!: () => void;
  const saving = withConfigWriteLock(async () => {
    await new Promise<void>(resolve => { finishSave = resolve; });
    h.savedRuntimeApply = { ok: true, status: 'hotApplied', transactionId: 'older-in-flight',
      runtimeGeneration: 7, selectionIntentGeneration: 9, coreState: 'committed', configurationDurable: true, changes: [{ label: 'Rule change from Save' }] };
  });
  h.freshApply.mockResolvedValueOnce({ ok: true, status: 'hotApplied', transactionId: 'new-external-apply',
    runtimeGeneration: 7, selectionIntentGeneration: 9, coreState: 'committed', configurationDurable: true });
  const owner = { savedRevision: 3, generation: 7, intent: 9 };
  h.app.applyRequested = owner;
  renderBar();
  await microtasks();
  expect(h.freshApply).not.toHaveBeenCalled();
  expect(h.savedRuntimeApply).toBeNull();
  finishSave();
  await saving;
  await microtasks();
  renderBar();
  expect(h.freshApply).toHaveBeenCalledExactlyOnceWith(undefined, owner);
  expect(h.states[0]).toMatchObject({ phase: 'idle', transactionId: 'new-external-apply' });
  expect(h.savedRuntimeApply).toBeNull();
  expect(toast.success).not.toHaveBeenCalled();
});

it('keeps the confirmation armed only for the saved settings the user saw', async () => {
  h.revertSaved.mockResolvedValue(true);
  h.app.pendingChanges = { ...h.app.pendingChanges, savedSettingsRevertToken: 'original' };
  click('home.pendingRevertSavedSettings');
  expect(button('common.confirm').props.className).toContain('confirming');
  h.app.pendingChanges = { ...h.app.pendingChanges, savedSettingsRevertToken: 'later' };
  click('home.pendingRevertSavedSettings');
  expect(h.revertSaved).not.toHaveBeenCalled();
  click('common.confirm');
  await microtasks();
  expect(h.revertSaved).toHaveBeenCalledOnce();
  expect(h.revertSaved).toHaveBeenCalledWith('later');
});

it('keeping the current connection releases only the restart choice and retains saved undo', async () => {
  h.app.pendingChanges = { ...h.app.pendingChanges, savedSettingsRevertToken: 'revert-token' };
  h.applyNow.mockResolvedValueOnce({ saved: true, status: 'restartRequired', restartConfirmation: 'restart-token' });
  click('home.pendingApplyBtn');
  const findPrompt = () => elements(renderBar()).find(element => element.type === RestartApplyDialog);
  await vi.waitFor(() => expect(findPrompt()).toBeDefined());
  const prompt = findPrompt() as ReactElement<Parameters<typeof RestartApplyDialog>[0]>;
  prompt.props.onDismiss();
  expect(findPrompt()).toBeUndefined();
  expect(button('home.pendingRevertSavedSettings')).toBeDefined();
  expect(h.cancelRestart).toHaveBeenCalledExactlyOnceWith('restart-token');
  expect(h.applyNow).toHaveBeenCalledTimes(1);
});

describe('pre-confirmed apply request', () => {
  it('applies the saved candidate and confirms its restart token without a second prompt or draft save', async () => {
    const owner = { savedRevision: 3, generation: 7, intent: 9 };
    h.app.applyRequested = owner;
    h.app.setApplyRequested.mockImplementation(requested => { h.app.applyRequested = requested; });
    h.freshApply.mockResolvedValueOnce({ ok: false, status: 'restartRequired', restartConfirmation: 'restart-token',
      reasons: [{ code: 'HOST_CARRIER_TRANSITION_REQUIRES_RESTART', path: 'proxyModeType' }] });
    h.applyNow.mockResolvedValueOnce({ saved: true, ok: true, status: 'applied', applyId: 3, runtimeGeneration: 7 });
    renderBar();
    await microtasks();
    renderBar();
    expect(h.app.setApplyRequested).toHaveBeenCalledExactlyOnceWith(null);
    expect(h.freshApply).toHaveBeenCalledExactlyOnceWith(undefined, owner);
    expect(h.applyNow).toHaveBeenCalledExactlyOnceWith('restart-token', undefined, expect.any(Function));
    expect(h.states[1]).toBeNull();
  });

  it.each([
    { path: 'runtime.prepare', detail: 'The core could not prepare the changes.' },
    { path: 'private=credential', detail: '' },
  ])('reports the owned automatic Apply rejection once and preserves the saved pending work ($path)', async ({ path, detail }) => {
    h.completedSaveRevision = 1;
    h.baseVersion = 'saved-config';
    const pending = { added: [], modified: [], removed: [], restartDeferred: true };
    h.app.pendingChanges = { ...pending, restartDeferred: false };
    h.pendingRead.mockResolvedValueOnce(pending);
    h.savedRuntimeApply = { ok: false, status: 'rejected', runtimeGeneration: 7, selectionIntentGeneration: 3,
      saveRevision: 1, configVersion: 'saved-config', pendingApply: true,
      reasons: [{ code: 'PREPARATION_DEADLINE_EXCEEDED', path }] };
    renderBar();
    await microtasks();
    const summary = 'Changes were saved. Automatic apply was rejected.';
    const reason = detail ? `${summary}\n${detail}` : summary;
    expect(markup()).toContain(reason);
    expect(markup()).not.toContain(path);
    expect(h.states[0]).toMatchObject({ phase: 'failed', reason, mainGeneration: 7 });
    expect(h.savedRuntimeApply).toBeNull();
    expect(h.app.pendingChanges).toEqual(pending);
    expect(h.pendingRead).toHaveBeenCalledOnce();
    button('home.pendingRetryBtn');
    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it.each(['empty', 'failed', 'superseded', 'feed'] as const)('reports a saved rejection using the observed pending work (%s)', async outcome => {
    const emptyPending = { added: [], modified: [], removed: [], restartDeferred: false };
    h.app.pendingChanges = emptyPending;
    if (outcome === 'empty') h.pendingRead.mockResolvedValueOnce(emptyPending);
    else h.pendingRead.mockRejectedValueOnce(new Error('Pending refresh unavailable'));
    h.savedRuntimeApply = { ok: false, status: 'rejected', runtimeGeneration: 7, selectionIntentGeneration: 3, pendingApply: true,
      reasons: [{ code: 'PREPARATION_FAILED', path: 'runtime.prepare' }] };
    renderBar();
    if (outcome === 'superseded') h.completedSaveRevision = 1;
    if (outcome === 'feed') h.app.pendingChanges = { ...emptyPending, restartDeferred: true };
    await microtasks();
    const message = 'Changes were saved. Automatic apply was rejected.\nThe core could not prepare the changes.';
    if (outcome === 'feed') {
      expect(markup()).toContain(message);
      button('home.pendingRetryBtn');
    } else {
      expect(renderBar()).toBeNull();
      expect(h.states[0]).toMatchObject({ phase: 'idle', reason: null });
    }
    expect(h.pendingRead).toHaveBeenCalledOnce();
    if (outcome === 'failed') {
      expect(toast.error).toHaveBeenCalledExactlyOnceWith(message);
    } else expect(toast.error).not.toHaveBeenCalled();
  });

  it.each(['generation', 'intent', 'version'] as const)('preserves the existing Apply state for a stale Save rejection (%s)', stale => {
    h.completedSaveRevision = 1;
    h.baseVersion = 'saved-config';
    Object.assign(h.app.proxyStatus, { ownedStopContext: { selectionIntentGeneration: 3 } });
    h.states[0] = { phase: 'failed', reason: 'earlier explicit failure', mainGeneration: 7 } satisfies ApplyState;
    h.savedRuntimeApply = { ok: false, status: 'rejected', runtimeGeneration: stale === 'generation' ? 6 : 7,
      selectionIntentGeneration: stale === 'intent' ? 2 : 3,
      saveRevision: 1, configVersion: stale === 'version' ? 'older' : 'saved-config' };
    renderBar();
    expect(h.states[0]).toMatchObject({ phase: 'failed', reason: 'earlier explicit failure', mainGeneration: 7 });
    expect(h.savedRuntimeApply).toBeNull();
    expect(h.pendingRead).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('waits for the exact Core receipt after an unconfirmed Save, then replaces recovery with the saved rejection', async () => {
    vi.useFakeTimers();
    const owner = { transactionId: 'save-poll', runtimeGeneration: 7, selectionIntentGeneration: 3 };
    h.savedRuntimeApply = { ok: false, status: 'unconfirmed', ...owner };
    renderBar();
    renderBar();
    h.coreRead.mockResolvedValueOnce({ ok: false, status: 'rejected', ...owner, selectionIntentGeneration: 2 })
      .mockResolvedValueOnce({ ok: false, status: 'rejected', ...owner,
        reasons: [{ code: 'PLAN_PRECONDITION_CHANGED', path: 'runtime.apply' }] });
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.states[0]).toMatchObject({ reconciling: true, coreRecovery: owner });
    await vi.advanceTimersByTimeAsync(2000);
    expect(markup()).toContain('Changes were saved. Automatic apply was rejected.\nhome.pendingHotConflict');
    expect(h.states[0]).toMatchObject({ phase: 'failed' });
    expect((h.states[0] as ApplyState).coreRecovery).toBeUndefined();
    button('home.pendingRetryBtn');
    expect(h.coreRead).toHaveBeenCalledTimes(2);
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('keeps a replaced takeover candidate pending without applying the latest saved configuration', async () => {
    const owner = { savedRevision: 3, generation: 7, intent: 9 };
    h.app.applyRequested = owner;
    h.app.setApplyRequested.mockImplementation(requested => { h.app.applyRequested = requested; });
    h.freshApply.mockResolvedValueOnce({ ok: false, status: 'conflict' });
    renderBar();
    await microtasks();
    renderBar();
    expect(h.freshApply).toHaveBeenCalledExactlyOnceWith(undefined, owner);
    expect(h.applyNow).not.toHaveBeenCalled();
    expect(h.states[0]).toMatchObject({ phase: 'failed' });
  });
});

describe('desktop host execution and four-account feedback', () => {
  it('polls HostOnly without a transaction and retains the bar at D=R until a physical receipt', async () => {
    await begin(owned('hostEffectsPending'));
    expect((h.states[0] as ApplyState).transactionId).toBeUndefined();
    expect(markup()).toContain('home.pendingHostEffectsPending');
    h.hostRead.mockResolvedValueOnce({ ...owned('hotApplied'), hostEffects: [effect] });
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.hostRead).toHaveBeenCalledExactlyOnceWith('host-only');
    expect(renderBar()).toBeNull();
    expect(h.coreRead).not.toHaveBeenCalled();
    expect(h.retryPersistence).not.toHaveBeenCalled();
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
  });

  it('requests a fresh Plan once and waits for its new confirmation rather than replaying Core Apply', async () => {
    await begin({ ...owned('hostEffectsFailed'),
      hostEffects: [{ ...effect, outcome: 'failedRestored', retryable: true }] });
    h.freshApply.mockResolvedValueOnce({ ok: false, status: 'impactConfirmationRequired', runtimeGeneration: 7,
      impactConfirmation: 'new-plan', coreImpacts: [], hostEffectPreviews: [effect.preview] });
    const review = button('home.pendingRetryHostBtn');
    review.props.onClick!(); review.props.onClick!();
    await microtasks();
    expect(h.freshApply).toHaveBeenCalledExactlyOnceWith();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    expect(h.retryPersistence).not.toHaveBeenCalled();
    const dialog = elements(renderBar()).find(e => e.type === ImpactApplyDialog);
    expect(dialog).toBeDefined();
    expect(h.states[2]).toMatchObject({ token: 'new-plan', hostEffects: [effect.preview] });
    h.applyNow.mockResolvedValueOnce({ saved: true, ...owned('hostEffectsPending'), hostExecutionId: 'host-next' });
    dialog!.props.onConfirm!();
    await microtasks();
    expect(h.applyNow).toHaveBeenNthCalledWith(2, undefined, 'new-plan', expect.any(Function));
    expect((h.states[0] as ApplyState).host).toMatchObject({ executionId: 'host-next', phase: 'pending' });
  });

  it('observes Core durability and host pending independently, without regressing a completed persistence receipt', async () => {
    await begin({ ...owned('hostEffectsPending'), transactionId: 'original-core',
      configurationDurable: false, coreState: 'committed' });
    h.coreRead.mockResolvedValueOnce({ ok: true, status: 'hotApplied', transactionId: 'original-core',
      runtimeGeneration: 7, selectionIntentGeneration: 9, configurationDurable: true });
    h.hostRead.mockResolvedValueOnce({ ...owned('hostEffectsPending'), transactionId: 'original-core',
      configurationDurable: false, coreState: 'committed' });
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.coreRead).toHaveBeenCalledExactlyOnceWith('original-core');
    expect(h.hostRead).toHaveBeenCalledExactlyOnceWith('host-only');
    const state = h.states[0] as ApplyState;
    expect(state.configurationDurable).toBe(true);
    expect(state.coreRecovery).toBeUndefined();
    expect(state.host?.phase).toBe('pending');
    expect(markup()).toContain('home.pendingHostCoreCommitted');
    expect(markup()).not.toContain('home.pendingRetryPersistenceBtn');
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.retryPersistence).not.toHaveBeenCalled();
  });

  it('does not accept an empty host result merely because the Core status says hotApplied', async () => {
    await begin(owned('hostEffectsPending'));
    h.hostRead.mockResolvedValueOnce({ ...owned('hotApplied'), hostEffects: [] });
    await vi.advanceTimersByTimeAsync(2000);
    expect((h.states[0] as ApplyState).host?.phase).toBe('pending');
    expect(markup()).toContain('home.pendingHostEffectsPending');
    expect(toast.success).not.toHaveBeenCalled();
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.retryPersistence).not.toHaveBeenCalled();
  });

  it('retains both debts when an explicit original-transaction persistence retry fails', async () => {
    await begin({ ...owned('hostEffectsFailed'), transactionId: 'original-core',
      configurationDurable: false, coreState: 'committed',
      hostEffects: [{ ...effect, outcome: 'failedRestored', retryable: true }] });
    h.retryPersistence.mockRejectedValueOnce(new Error('disk unavailable'));
    click('home.pendingRetryPersistenceBtn');
    await microtasks();
    const state = h.states[0] as ApplyState;
    expect(state.coreRecovery?.transactionId).toBe('original-core');
    expect(state.configurationDurable).toBe(false);
    expect(state.host).toMatchObject({ executionId: 'host-only', phase: 'failed' });
    expect(markup()).toContain('home.pendingHostAndDurabilityPending');
    expect(h.retryPersistence).toHaveBeenCalledExactlyOnceWith('original-core');
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    expect(h.freshApply).not.toHaveBeenCalled();
  });

  it('offers only a host status read while cleanup is unknown, without any automatic retry', async () => {
    const unknown = { ...effect, outcome: 'unknown' as const, cleanupPending: true, retryable: false };
    await begin({ ...owned('hostEffectsFailed'), hostEffects: [unknown] });
    expect(elements(renderBar()).some(e => e.type === 'button' && text(e.props.children) === 'home.pendingRetryHostBtn')).toBe(false);
    h.hostRead.mockResolvedValueOnce({ ...owned('hostEffectsFailed'), hostEffects: [unknown] });
    click('home.pendingCheckHostBtn');
    renderBar();
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.hostRead).toHaveBeenCalledExactlyOnceWith('host-only');
    expect((h.states[0] as ApplyState).host?.phase).toBe('failed');
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.retryPersistence).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
  });
});


describe('desktop new HostOnly attempt retains original Core recovery', () => {
  it('keeps the original transaction leg after the same-intent HostOnly retry completes', async () => {
    await begin({ ...owned('hostEffectsFailed'), transactionId: 'original-core',
      configurationDurable: false, coreState: 'committed',
      hostEffects: [{ ...effect, outcome: 'failedRestored', retryable: true }] });
    h.freshApply.mockResolvedValueOnce({ ...owned('hostEffectsPending'), hostExecutionId: 'host-next',
      selectionIntentGeneration: 9, configurationDurable: false });
    click('home.pendingRetryHostBtn');
    await microtasks();
    renderBar();
    expect((h.states[0] as ApplyState).coreRecovery).toEqual({ transactionId: 'original-core',
      runtimeGeneration: 7, selectionIntentGeneration: 9 });
    h.hostRead.mockResolvedValueOnce({ ...owned('hotApplied'), hostExecutionId: 'host-next',
      selectionIntentGeneration: 9, hostEffects: [effect], configurationDurable: true });
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.hostRead).toHaveBeenCalledExactlyOnceWith('host-next');
    const state = h.states[0] as ApplyState;
    expect(state.host?.phase).toBe('settled');
    expect(state.configurationDurable).toBe(false);
    expect(state.coreRecovery?.transactionId).toBe('original-core');
    expect(state.phase).toBe('durabilityPending');
    expect(markup()).toContain('home.pendingHotDurabilityPending');
    expect(markup()).toContain('home.pendingRetryPersistenceBtn');
    expect(h.retryPersistence).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
  });

  it('exits only a source-confirmed obsolete Core recovery and leaves failed host debt visible', async () => {
    await begin({ ...owned('hostEffectsFailed'), transactionId: 'original-core',
      configurationDurable: false, coreState: 'committed',
      hostEffects: [{ ...effect, outcome: 'failedRestored', retryable: true }] });
    h.coreRead.mockResolvedValueOnce({ ok: false, status: 'conflict', transactionId: 'original-core',
      reasons: [{ code: 'OWNER_STATE_SUPERSEDED', path: 'desired' }] });
    await vi.advanceTimersByTimeAsync(2000);
    expect((h.states[0] as ApplyState).persistenceRecoveryEnded).toBe(true);
    click('home.pendingExitPersistenceRecoveryBtn');
    const state = h.states[0] as ApplyState;
    expect(state.coreRecovery).toBeUndefined();
    expect(state.host).toMatchObject({ executionId: 'host-only', phase: 'failed' });
    expect(markup()).toContain('home.pendingHostCoreCommittedFailed');
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.retryPersistence).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
  });
});


describe('host review owns its saved candidate and explicit Stop boundary', () => {
  it('cancels a fresh impact offer when the saved candidate changes during the request', async () => {
    await begin({ ...owned('hostEffectsFailed'),
      hostEffects: [{ ...effect, outcome: 'failedRestored', retryable: true }] });
    let finish!: (result: PendingApplyResult) => void;
    h.freshApply.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    click('home.pendingRetryHostBtn');
    await microtasks();
    expect(h.freshApply).toHaveBeenCalledTimes(1);
    h.app.config = { savedVersion: 'changed-during-plan' };
    finish({ ok: false, status: 'impactConfirmationRequired', impactConfirmation: 'obsolete-offer',
      runtimeGeneration: 7, coreImpacts: [], hostEffectPreviews: [effect.preview] });
    await microtasks();
    expect(h.cancelImpact).toHaveBeenCalledExactlyOnceWith('obsolete-offer');
    expect(h.states[2]).toBeNull();
    expect((h.states[0] as ApplyState).host?.phase).not.toBe('settled');
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    expect(h.retryPersistence).not.toHaveBeenCalled();
  });

  it('does not issue the fresh Plan request after an attributed Stop already cancelled the caller', async () => {
    await begin({ ...owned('hostEffectsFailed'),
      hostEffects: [{ ...effect, outcome: 'failedRestored', retryable: true }] });
    click('home.pendingRetryHostBtn');
    const listener = h.lifecycleReady.mock.calls[0][0] as (event: unknown) => void;
    listener({ kind: 'stop', phase: 'stopped', terminal: true, mainGeneration: 8 });
    await microtasks();
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    expect(h.retryPersistence).not.toHaveBeenCalled();
    expect((h.states[0] as ApplyState).host?.phase).not.toBe('settled');
  });
});


describe('desktop HostOnly projection preserves the old persistence account', () => {
  it('finishes host observation and then retries only the separately observed original Core transaction', async () => {
    await begin({ ...owned('hostEffectsPending'), persistenceTransactionId: 'original-core', configurationDurable: false });
    expect((h.states[0] as ApplyState).transactionId).toBeUndefined();
    expect((h.states[0] as ApplyState).coreRecovery?.selectionIntentGeneration).toBeUndefined();
    expect(button('home.pendingRetryPersistenceBtn').props.disabled).toBe(true);
    h.coreRead.mockResolvedValueOnce({ ok: true, status: 'hotDurabilityPending', transactionId: 'original-core',
      runtimeGeneration: 7, selectionIntentGeneration: 9, configurationDurable: false });
    h.hostRead.mockResolvedValueOnce({ ...owned('hotApplied'), persistenceTransactionId: 'original-core',
      configurationDurable: false, hostEffects: [effect] });
    await vi.advanceTimersByTimeAsync(2000);
    renderBar();
    expect(h.coreRead).toHaveBeenCalledExactlyOnceWith('original-core');
    expect(h.hostRead).toHaveBeenCalledExactlyOnceWith('host-only');
    expect((h.states[0] as ApplyState).host?.phase).toBe('settled');
    expect((h.states[0] as ApplyState).coreRecovery?.selectionIntentGeneration).toBe(9);
    expect(markup()).toContain('home.pendingHotDurabilityPending');
    h.retryPersistence.mockResolvedValueOnce({ ok: true, status: 'hotApplied', transactionId: 'original-core',
      runtimeGeneration: 7, selectionIntentGeneration: 9, configurationDurable: true });
    click('home.pendingRetryPersistenceBtn');
    await microtasks();
    expect(h.retryPersistence).toHaveBeenCalledExactlyOnceWith('original-core');
    expect(renderBar()).toBeNull();
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
  });
});


describe('desktop native listener cleanup stays independent', () => {
  const native: NativeRetirementDebt = { transactionId: 'native-A', runtimeGeneration: 7, selectionIntentGeneration: 9,
    retirementState: 'UNKNOWN', reason: { code: 'LISTENER_RETIREMENT_FAILED', path: 'inbounds' } };
  const empty = (): PendingNodeChanges => ({ added: [], modified: [], removed: [], restartDeferred: false });
  const receipt = (over: Partial<PendingApplyResult> = {}): PendingApplyResult => ({ ok: false,
    status: 'nativeCleanupUnknown', transactionId: 'native-A', runtimeGeneration: 7, selectionIntentGeneration: 9,
    coreState: 'committed', configurationDurable: true, retirementState: 'UNKNOWN', nativeRetirements: [native], ...over });

  it('preserves independent native debt across a same-generation Save receipt', () => {
    h.app.pendingChanges = empty();
    h.states[0] = { phase: 'failed', reason: 'prior explicit failure', nativeRetirements: [native] } satisfies ApplyState;
    h.savedRuntimeApply = { ...receipt(), status: 'hotApplied', ok: true, transactionId: 'save-after-old-native', nativeRetirements: undefined, changes: [{ label: 'Rule change from Save' }] };
    renderBar();
    expect(markup()).toContain('home.pendingCheckNativeBtn');
    expect(h.states[0]).toMatchObject({ phase: 'idle', nativeRetirements: [native] });
    expect(toast.success).not.toHaveBeenCalled();
  });
  async function start(over: Partial<PendingApplyResult> = {}) {
    h.applyNow.mockResolvedValueOnce({ ...receipt(over), saved: true });
    click('home.pendingApplyBtn');
    await vi.waitFor(() => expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]));
    h.app.pendingChanges = empty();
    renderBar();
  }

  it('shows the real durable committed result at empty deletion scope and never toasts success', async () => {
    await start();
    const html = markup();
    expect(html).toContain('home.pendingNativeCleanupUnknown');
    expect(html).toContain('home.pendingNativeSavedActive');
    expect(html).toContain('home.pendingNativeCleanupDetail');
    expect(html).toContain('home.pendingCheckNativeBtn');
    expect(html).not.toContain('home.pendingRetryBtn');
    expect(html).not.toContain('home.pendingIgnoreBtn');
    expect(toast.success).not.toHaveBeenCalled();
    expect(h.nativeRead).not.toHaveBeenCalled();
    expect(h.coreRead).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    const details = elements(renderBar()).find(element => element.type === 'button'
      && text(element.props.children).includes('home.pendingNativeCleanupUnknown'));
    details!.props.onClick!();
    const expanded = markup();
    expect(expanded).toContain('white-space:normal');
    expect(expanded).toContain('<p>home.pendingNativeCleanupDetail</p>');
    expect(expanded).not.toContain('native-A');
  });

  it('the real popover effect keeps browser outside-click/Escape behavior and releases its listeners', async () => {
    const add = vi.fn(), remove = vi.fn();
    vi.stubGlobal('document', { addEventListener: add, removeEventListener: remove });
    await start();
    const inside = {}, outside = {};
    const root = renderBar() as ReactElement<{ ref: { current: { contains: (target: unknown) => boolean } | null } }>;
    root.props.ref.current = { contains: target => target === inside };
    const open = () => {
      const details = elements(renderBar()).find(element => element.type === 'button'
        && text(element.props.children).includes('home.pendingNativeCleanupUnknown'));
      details!.props.onClick!();
      return markup();
    };
    expect(add).not.toHaveBeenCalled();
    expect(open()).toContain('class="pd-pop"');
    expect(add.mock.calls.map(([kind]) => kind)).toEqual(['mousedown', 'keydown']);
    const down = add.mock.calls[0][1] as (event: { target: unknown }) => void;
    const key = add.mock.calls[1][1] as (event: { key: string }) => void;
    down({ target: inside }); key({ key: 'Enter' });
    expect(markup()).toContain('class="pd-pop"');
    key({ key: 'Escape' });
    expect(markup()).not.toContain('class="pd-pop"');
    expect(remove).toHaveBeenCalledWith('mousedown', down);
    expect(remove).toHaveBeenCalledWith('keydown', key);
    expect(open()).toContain('class="pd-pop"');
    const outsideDown = add.mock.calls[2][1] as (event: { target: unknown }) => void;
    outsideDown({ target: outside });
    expect(markup()).not.toContain('class="pd-pop"');
    expect(remove).toHaveBeenCalledWith('mousedown', outsideDown);
    expect(open()).toContain('class="pd-pop"');
    const finalDown = add.mock.calls[4][1], finalKey = add.mock.calls[5][1];
    unmount();
    expect(remove).toHaveBeenCalledWith('mousedown', finalDown);
    expect(remove).toHaveBeenCalledWith('keydown', finalKey);
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    expect(h.nativeRead).not.toHaveBeenCalled();
    expect(h.freshApply).not.toHaveBeenCalled();
  });

  it('keeps normal accepted-carrier PENDING successful, then receives delayed UNKNOWN through the pending feed', async () => {
    h.applyNow.mockResolvedValueOnce({ ...receipt({ ok: true, status: 'hotApplied', retirementState: 'PENDING',
      nativeRetirements: undefined }), saved: true });
    click('home.pendingApplyBtn');
    await vi.waitFor(() => expect((h.states[0] as ApplyState).configurationDurable).toBe(true));
    h.app.pendingChanges = empty();
    expect(renderBar()).toBeNull();
    expect(toast.success).not.toHaveBeenCalled();
    h.app.pendingChanges = { ...empty(), nativeRetirements: [native] };
    expect(markup()).toContain('home.pendingNativeCleanupUnknown');
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    expect(h.freshApply).not.toHaveBeenCalled();
  });

  it('restores a native-only pending push with no local Apply owner and keeps it after an empty late frame', () => {
    h.app.pendingChanges = { ...empty(), nativeRetirements: [native] };
    expect(markup()).toContain('home.pendingNativeCleanupUnknown');
    expect((h.states[0] as ApplyState).transactionId).toBeUndefined();
    h.app.pendingChanges = empty();
    expect(markup()).toContain('home.pendingNativeCleanupUnknown');
    expect(markup()).not.toContain('home.pendingNativeSavedActive');
    expect(h.applyNow).not.toHaveBeenCalled();
    expect(h.nativeRead).not.toHaveBeenCalled();
    expect(h.coreRead).not.toHaveBeenCalled();
  });

  it('retains A through a successor HostOnly B acceptance and checks only A original transaction', async () => {
    await start({ hostExecutionId: 'host-B', selectionIntentGeneration: 10, transactionId: undefined,
      coreState: 'unchanged', hostEffects: [effect] });
    expect((h.states[0] as ApplyState).host).toMatchObject({ executionId: 'host-B', phase: 'settled' });
    expect(markup()).toContain('home.pendingNativeHostSettled');
    Object.assign(h.app.proxyStatus, { ownedStopContext: { selectionIntentGeneration: 11 } });
    h.nativeRead.mockResolvedValueOnce(receipt({ nativeRetirements: [], retirementState: 'DRAINED' }));
    const check = button('home.pendingCheckNativeBtn');
    check.props.onClick!(); check.props.onClick!();
    await microtasks();
    expect(h.nativeRead).toHaveBeenCalledExactlyOnceWith('native-A');
    expect(h.app.refreshPendingChanges).toHaveBeenCalledExactlyOnceWith(expect.any(Function));
    expect(h.coreRead).not.toHaveBeenCalled();
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
    expect((h.states[0] as ApplyState).host?.phase).toBe('settled');
    expect(markup()).toContain('home.pendingNativeCleanupUnknown');
    expect(h.hostRead).not.toHaveBeenCalled();
    expect(h.retryPersistence).not.toHaveBeenCalled();
    expect(h.freshApply).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
  });

  it('drops the pending read from an unmounted native observation', async () => {
    await start();
    h.nativeRead.mockResolvedValueOnce(receipt());
    let finish!: (pending: PendingNodeChanges) => void;
    h.pendingRead.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    click('home.pendingCheckNativeBtn');
    await microtasks();
    expect(h.pendingRead).toHaveBeenCalledOnce();

    unmount();
    finish({ ...empty(), restartDeferred: true });
    await microtasks();

    expect(h.app.pendingChanges).toEqual(empty());
  });

  it.each(['wrong transaction', 'wrong generation', 'wrong intent', 'missing owner'] as const)(
    'a %s native check cannot add a foreign proof or clear A', async route => {
      await start();
      const foreign = { ...native, transactionId: 'foreign' };
      h.nativeRead.mockResolvedValueOnce(receipt({ nativeRetirements: [foreign],
        ...(route === 'wrong transaction' ? { transactionId: 'other' } : route === 'wrong generation'
          ? { runtimeGeneration: 8 } : route === 'wrong intent' ? { selectionIntentGeneration: 10 }
            : { transactionId: undefined, hostExecutionId: 'native-A' }) }));
      click('home.pendingCheckNativeBtn'); await microtasks();
      expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
      expect(markup()).toContain('home.pendingNativeCleanupUnknown');
      expect(h.nativeRead).toHaveBeenCalledExactlyOnceWith('native-A');
      expect(h.coreRead).not.toHaveBeenCalled();
    });

  it('a native-only check stays read-only while the original generic status later advances pending D', async () => {
    h.applyNow.mockResolvedValueOnce({ ...receipt({ configurationDurable: false }), saved: true });
    click('home.pendingApplyBtn');
    await vi.waitFor(() => expect((h.states[0] as ApplyState).configurationDurable).toBe(false));
    h.app.pendingChanges = empty();
    vi.useFakeTimers();
    renderBar();
    h.nativeRead.mockResolvedValueOnce(receipt({ configurationDurable: false }));
    click('home.pendingCheckNativeBtn'); await microtasks();
    expect(h.nativeRead).toHaveBeenCalledExactlyOnceWith('native-A');
    expect(h.coreRead).not.toHaveBeenCalled();
    expect((h.states[0] as ApplyState).configurationDurable).toBe(false);
    // Provider readiness is observed by the original D endpoint, whose backend may perform its existing full-owner ACK.
    h.coreRead.mockResolvedValueOnce(receipt({ configurationDurable: true }));
    await vi.advanceTimersByTimeAsync(2000);
    expect(h.coreRead).toHaveBeenCalledExactlyOnceWith('native-A');
    expect(h.nativeRead).toHaveBeenCalledTimes(1);
    expect((h.states[0] as ApplyState).coreRecovery).toBeUndefined();
    expect((h.states[0] as ApplyState).configurationDurable).toBe(true);
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
    expect(markup()).toContain('home.pendingNativeCleanupUnknown');
    expect(markup()).toContain('home.pendingNativeSavedActive');
    expect(h.retryPersistence).not.toHaveBeenCalled();
    expect(h.applyNow).toHaveBeenCalledTimes(1);
    expect(h.freshApply).not.toHaveBeenCalled();
  });

  it('finishes D independently and keeps native A while the same host receipt remains accepted', async () => {
    await start({ configurationDurable: false, hostExecutionId: 'host-B', hostEffects: [effect] });
    expect(markup()).toContain('home.pendingNativeSaveUnconfirmed');
    h.retryPersistence.mockResolvedValueOnce(receipt({ hostExecutionId: 'host-B', hostEffects: [effect] }));
    click('home.pendingRetryPersistenceBtn'); await microtasks();
    expect(h.retryPersistence).toHaveBeenCalledExactlyOnceWith('native-A');
    expect((h.states[0] as ApplyState).coreRecovery).toBeUndefined();
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
    expect(markup()).toContain('home.pendingNativeSavedActive');
    expect(markup()).toContain('home.pendingNativeHostSettled');
    expect(toast.success).not.toHaveBeenCalled();
  });

  it('a new successful Apply racing a native feed cannot overwrite the newly observed original debt', async () => {
    let finish!: (result: unknown) => void;
    h.applyNow.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    click('home.pendingApplyBtn'); await microtasks();
    h.app.pendingChanges = { ...empty(), nativeRetirements: [native] };
    renderBar();
    finish({ saved: true, ok: true, status: 'hotApplied', transactionId: 'new-B', runtimeGeneration: 7,
      selectionIntentGeneration: 10, coreState: 'committed', configurationDurable: true });
    await microtasks();
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
    expect(markup()).toContain('home.pendingNativeCleanupUnknown');
    expect(toast.success).not.toHaveBeenCalled();
  });

  it('clears only after terminal process completion plus matching fresh status and rejects late A push', async () => {
    await start();
    const listener = h.lifecycleReady.mock.calls[0][0] as (event: unknown) => void;
    h.app.proxyStatus = { running: true, mainGeneration: 8 };
    renderBar();
    expect(markup()).toContain('home.pendingNativeCleanupUnknown');
    listener({ kind: 'restart', phase: 'failed', terminal: true, mainGeneration: 8 });
    await microtasks();
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
    listener({ kind: 'stop', phase: 'stopped', terminal: false, mainGeneration: 8 });
    await microtasks();
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([native]);
    h.app.proxyStatus = { running: false, mainGeneration: 8 };
    listener({ kind: 'stop', phase: 'stopped', terminal: true, mainGeneration: 8 });
    await microtasks();
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([]);
    h.app.pendingChanges = { ...empty(), nativeRetirements: [native] };
    expect(renderBar()).toBeNull();
    expect((h.states[0] as ApplyState).nativeRetirements).toEqual([]);
  });
});

describe('a known Apply failure settles once the pending set is published elsewhere', () => {
  const owner = { transactionId: 'tx-u', runtimeGeneration: 7, selectionIntentGeneration: 9 };
  const empty = (): PendingNodeChanges => ({ added: [], modified: [], removed: [], restartDeferred: false });
  async function unconfirmed(): Promise<void> {
    h.applyNow.mockResolvedValueOnce({ ...owner, ok: false, status: 'unconfirmed', saved: true });
    click('home.pendingApplyBtn');
    await vi.waitFor(() => expect((h.states[0] as ApplyState).reconciling).toBe(true));
    vi.useFakeTimers();
    renderBar();
  }

  it('clears a rejected Apply reply even when it has a transaction ID', async () => {
    h.applyNow.mockResolvedValueOnce({ ...owner, ok: false, status: 'rejected', saved: true });
    click('home.pendingApplyBtn');
    await vi.waitFor(() => expect((h.states[0] as ApplyState).phase).toBe('failed'));
    expect(renderBar()).not.toBeNull();
    h.app.pendingChanges = empty();
    renderBar();
    expect(renderBar()).toBeNull();
  });

  it.each([['after', 'rejected', false], ['before', 'rejected', false], ['before', 'unconfirmed', true]] as const)(
    'pending clears %s the poll answers %s', async (order, status, kept) => {
      await unconfirmed();
      h.coreRead.mockResolvedValue({ ...owner, ok: false, status, reasons: [{ code: 'PREPARATION_FAILED', path: 'runtime' }] });
      if (order === 'before') { h.app.pendingChanges = empty(); renderBar(); }
      await vi.advanceTimersByTimeAsync(2000);
      if (order === 'after') { expect(renderBar()).not.toBeNull(); h.app.pendingChanges = empty(); }
      renderBar();
      expect(renderBar() !== null).toBe(kept);
    });
});
