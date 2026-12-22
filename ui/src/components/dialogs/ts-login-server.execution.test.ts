import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { TsLoginModeSwitch } from './TsLoginModeSwitch';
import type { ServerConfig } from '@/contracts/types';
import { api } from '@/ipc';
import { executeTsLogin, planTsLoginSubmit, readTsLoginHints, tsLoginErrorReason, type TsLoginExecution } from './ts-login-server';

it('reads only idle profiles from disk and never treats a missing or old STATUS as logout', async () => {
  const disk = vi.spyOn(api.server, 'tailscaleStateExists').mockResolvedValue({ idle: false });
  const snapshot = {
    connected: true,
    mainCoreHold: { mainGeneration: 7, serverIds: ['live', 'starting'] },
    statuses: [{ serverId: 'live', backendState: 'Running', loggedIn: true, expired: false,
      tailscaleIPs: [], peers: [], canShareFiles: false, waitingFileCount: 0, receivingFileCount: 0, unreadFileCount: 0 }],
  };
  try {
    const proxy = { running: true, mainGeneration: 7 };
    expect(await readTsLoginHints(['live'], null)).toEqual({});
    expect(await readTsLoginHints(['live', 'starting', 'idle'], proxy, snapshot)).toEqual({ live: true, idle: false });
    expect(await readTsLoginHints(['live'], { ...proxy, mainGeneration: 8 }, snapshot)).toEqual({});
    expect(disk).toHaveBeenCalledExactlyOnceWith(['idle'], true);
  } finally {
    disk.mockRestore();
  }
});

function execution(overrides: Partial<TsLoginExecution> = {}): TsLoginExecution {
  return { isActive: () => true, prepare: vi.fn(async () => {}), logout: vi.fn(async () => {}),
    save: vi.fn(async () => {}), onSaved: vi.fn(), refresh: vi.fn(async () => {}),
    start: vi.fn(async () => ({ started: true })), cancel: vi.fn(async () => {}), ...overrides };
}

describe('save followed by authorization', () => {
  it('backend replacement prepares and invokes once, then refreshes without renderer identity or configuration writes', async () => {
    const order: string[] = [];
    const input = execution({ backendReplacement: true, verifyState: vi.fn(async () => true),
      prepare: vi.fn(async () => { order.push('prepare'); }),
      start: vi.fn(async () => { order.push('start'); return { started: false, reason: 'inMainCore' }; }),
      refresh: vi.fn(async () => { order.push('refresh'); }) });
    expect(await executeTsLogin(input)).toEqual({ phase: 'handedOff' });
    expect(order).toEqual(['prepare', 'start', 'refresh']);
    for (const fn of [input.verifyState, input.logout, input.save, input.onSaved, input.cancel]) expect(fn).not.toHaveBeenCalled();
    expect(input.start).toHaveBeenCalledOnce();
    expect(input.refresh).toHaveBeenCalledOnce();
  });

  it.each([
    'mainCoreChanged', 'cancelled', 'nativeRetirementUnknown', 'profileBindingUnknown', 'stateRevisionChanged',
    'candidateConfigurationChanged', 'configurationPending', 'unsavedConfiguration', 'retainedAuthKeyUnavailable',
    'retainedAuthKeyAuthorityChanged', 'credentialRevisionChanged', 'invalidCredentialIntent', 'credentialCommitUnknown',
  ])(
    'refreshes the possibly committed backend candidate after %s without exposing raw diagnostics', async reason => {
      const input = execution({ backendReplacement: true, start: vi.fn(async () => { throw { code: 'TAILSCALE_LOGIN_FAILED', message: reason }; }) });
      expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason });
      expect(input.refresh).toHaveBeenCalledOnce();
      expect(input.cancel).toHaveBeenCalledOnce();
      expect(input.save).not.toHaveBeenCalled();
      expect(tsLoginErrorReason({ code: 'OTHER', message: reason })).toBeUndefined();
      expect(tsLoginErrorReason({ code: 'TAILSCALE_LOGIN_FAILED', message: reason + ' PRIVATE_KEY' })).toBeUndefined();
    });

  it('distinguishes a save blocked by unapplied changes from a changed authorization binding', async () => {
    const input = execution({ save: vi.fn(async () => { throw { code: 'configurationPending' }; }) });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'blockedByPending' });
    expect(input.onSaved).not.toHaveBeenCalled();
    expect(input.start).not.toHaveBeenCalled();
  });

  it('refreshes after a cancelled replacement settles and retains its exact cancellation', async () => {
    let active = true;
    let finish!: (value: { started: boolean; reason: string }) => void;
    const input = execution({ backendReplacement: true, isActive: () => active,
      start: vi.fn(() => new Promise<{ started: boolean; reason: string }>(resolve => { finish = resolve; })) });
    const pending = executeTsLogin(input);
    await vi.waitFor(() => expect(input.start).toHaveBeenCalledOnce());
    active = false;
    expect(input.refresh).not.toHaveBeenCalled();
    finish({ started: false, reason: 'cancelled' });
    expect(await pending).toEqual({ phase: 'cancelled' });
    expect(input.refresh).toHaveBeenCalledOnce();
    expect(input.cancel).toHaveBeenCalledOnce();
  });

  it('a refresh failure preserves a specific backend failure and reports stale configuration separately', async () => {
    const input = execution({ backendReplacement: true,
      start: async () => { throw { code: 'IOS_VPN_PERMISSION_DENIED', message: 'private' }; },
      refresh: vi.fn(async () => { throw new Error('private'); }) });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'IOS_VPN_PERMISSION_DENIED', refreshFailed: true });
    expect(input.refresh).toHaveBeenCalledOnce();
  });

  it('a handed-off replacement whose mirror cannot refresh does not cancel the connected main producer', async () => {
    const input = execution({ backendReplacement: true, refresh: async () => { throw new Error('private'); } });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'configurationRefreshFailed', refreshFailed: true });
    expect(input.cancel).not.toHaveBeenCalled();
  });
  it('explicit capacity code survives the authorization flow and still cancels the original attempt', async () => {
    const input = execution({ start: async () => { throw { code: 'ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED', message: 'private' }; } });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED' });
    expect(input.cancel).toHaveBeenCalledOnce();
    const ordinary = execution({ start: async () => { throw new Error('ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED'); } });
    expect(await executeTsLogin(ordinary)).toEqual({ phase: 'failed', reason: 'authorizationRequestFailed' });
  });
  it('failed authorization preserves the saved identity and retry updates instead of adding twice', async () => {
    let saved: ServerConfig | undefined;
    const additions: string[] = [];
    const mint = vi.fn(() => 'saved-node');
    for (let index = 0; index < 2; index++) {
      const plan = planTsLoginSubmit({ existing: saved, mode: 'browser', authKey: '', controlUrl: '', hasState: false, mintId: mint });
      const input = execution({ save: async () => { if (plan.persist === 'add') additions.push(plan.server.id); },
        onSaved: () => { saved = plan.server; }, start: async () => { throw new Error('PRIVATE_KEY_MUST_NOT_APPEAR'); } });
      const result = await executeTsLogin(input);
      expect(result).toEqual({ phase: 'failed', reason: 'authorizationRequestFailed' });
      expect(input.cancel).toHaveBeenCalledOnce();
      expect(saved?.id).toBe('saved-node');
    }
    expect(additions).toEqual(['saved-node']);
    expect(mint).toHaveBeenCalledOnce();
  });

  it('preserves an already-saved profile but does not start independent auth on an unconfirmed hot apply', async () => {
    const order: string[] = [];
    const input = execution({
      save: async () => ({ status: 'runtimePending' }),
      onSaved: () => { order.push('saved'); },
      refresh: async () => { order.push('refresh'); },
      cancel: async () => { order.push('cancel'); },
    });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'readyUnknown' });
    expect(order).toEqual(['saved', 'refresh', 'cancel']);
    expect(input.start).not.toHaveBeenCalled();
  });

  it('waits for the original save to settle, then starts the same request once', async () => {
    let settled!: (receipt: { status: 'saved' }) => void;
    const input = execution({ save: vi.fn(() => new Promise<{ status: 'saved' }>(resolve => { settled = resolve; })) });
    const pending = executeTsLogin(input);
    await vi.waitFor(() => expect(input.save).toHaveBeenCalledOnce());
    expect(input.start).not.toHaveBeenCalled();
    expect(input.cancel).not.toHaveBeenCalled();
    settled({ status: 'saved' });
    expect(await pending).toEqual({ phase: 'handedOff' });
    expect(input.save).toHaveBeenCalledOnce();
    expect(input.onSaved).toHaveBeenCalledOnce();
    expect(input.start).toHaveBeenCalledOnce();
    expect(input.cancel).not.toHaveBeenCalled();
  });

  it('preserves the original authorization when its claimed producer outlasts a save', async () => {
    const input = execution({ save: async () => ({ status: 'deferred', reason: 'tailscaleLoginInFlight' }) });
    expect(await executeTsLogin(input)).toEqual({ phase: 'deferred', reason: 'tailscaleLoginInFlight' });
    expect(input.onSaved).not.toHaveBeenCalled();
    expect(input.start).not.toHaveBeenCalled();
    expect(input.cancel).not.toHaveBeenCalled();
  });

  it('close before prepare resolves prevents save/start and awaits cancellation', async () => {
    let active = true;
    let finishPrepare!: () => void;
    let finishCancel!: () => void;
    const input = execution({ isActive: () => active,
      prepare: () => new Promise<void>((resolve) => { finishPrepare = resolve; }),
      cancel: vi.fn(() => new Promise<void>((resolve) => { finishCancel = resolve; })) });
    let ended = false;
    const pending = executeTsLogin(input).then((result) => { ended = true; return result; });
    active = false;
    finishPrepare();
    await vi.waitFor(() => expect(input.cancel).toHaveBeenCalledOnce());
    expect(input.save).not.toHaveBeenCalled();
    expect(input.start).not.toHaveBeenCalled();
    expect(ended).toBe(false);
    finishCancel();
    expect(await pending).toEqual({ phase: 'cancelled' });
  });

  it('close during a successful save retains the persisted node but does not start authorization', async () => {
    let active = true;
    const input = execution({ isActive: () => active, save: async () => { active = false; } });
    expect(await executeTsLogin(input)).toEqual({ phase: 'cancelled' });
    expect(input.onSaved).toHaveBeenCalledOnce();
    expect(input.start).not.toHaveBeenCalled();
    expect(input.cancel).toHaveBeenCalledOnce();
  });

  it('authorization can detach the panel while invoke awaits the main observer without a late cancel', async () => {
    let active = true;
    let finish!: (value: { started: boolean; reason: string }) => void;
    const input = execution({ isActive: () => active, start: () => new Promise(resolve => { finish = resolve; }) });
    const pending = executeTsLogin(input);
    await vi.waitFor(() => expect(input.onSaved).toHaveBeenCalledOnce());
    active = false;
    finish({ started: false, reason: 'inMainCore' });
    expect(await pending).toEqual({ phase: 'cancelled' });
    expect(input.cancel).not.toHaveBeenCalled();
  });

  it.each(['IOS_FOREGROUND_REQUIRED', 'IOS_VPN_PERMISSION_DENIED', 'TAILSCALE_IDENTITY_RETIREMENT_REQUIRED'])('preserves %s without disclosing diagnostics or retrying', async code => {
    const input = execution({ start: vi.fn(async () => { throw { code, message: 'private token/path' }; }) });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: code });
    expect(input.start).toHaveBeenCalledOnce();
    expect(input.logout).not.toHaveBeenCalled();
    expect(input.cancel).toHaveBeenCalledOnce();
  });

  it('fresh state-query failure blocks logout/save/start and cannot claim save success', async () => {
    const input = execution({ verifyState: async () => { throw new Error('unavailable'); } });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'stateQueryFailed' });
    expect(input.logout).not.toHaveBeenCalled();
    expect(input.save).not.toHaveBeenCalled();
    expect(input.onSaved).not.toHaveBeenCalled();
    expect(input.start).not.toHaveBeenCalled();
  });

  it('main-core logout rejection retains a specific reason and does not overwrite saved credentials', async () => {
    const input = execution({ verifyState: async () => true,
      logout: async () => { throw { code: 'TAILSCALE_LOGOUT_MAIN_CORE', message: 'PRIVATE_KEY' }; } });
    expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'mainCoreInUse' });
    expect(input.save).not.toHaveBeenCalled();
    expect(input.start).not.toHaveBeenCalled();
  });

  it('browser selection clears a saved preauth key and persists the explicit mode change', () => {
    const existing = { id: 'ts1', protocol: 'tailscale', tailscaleSettings: { authKey: 'private' } } as ServerConfig;
    const plan = planTsLoginSubmit({ existing, mode: 'browser', authKey: '', controlUrl: '', hasState: true, mintId: () => 'new' });
    expect(plan.persist).toBe('update');
    expect(plan.server.tailscaleSettings?.authKey).toBeUndefined();
    expect(existing.tailscaleSettings?.authKey).toBe('private');
  });
});

it('switching mode is blocked while prepare/save is pending, so the current submit completes once', async () => {
  let active = true;
  let submitting = true;
  let finishPrepare!: () => void;
  const onChange = vi.fn(() => { active = false; });
  const input = execution({ isActive: () => active, prepare: () => new Promise<void>((resolve) => { finishPrepare = resolve; }) });
  const pending = executeTsLogin(input).then((result) => { if (active) submitting = false; return result; });
  const switcher = TsLoginModeSwitch({ mode: 'browser', submitting, label: 'method', browserLabel: 'browser', authkeyLabel: 'key', onChange });
  expect(renderToStaticMarkup(switcher).match(/disabled=""/g)).toHaveLength(2);
  const buttons = switcher.props.children as Array<{ props: { onClick: () => void; disabled: boolean } }>;
  for (const button of buttons) button.props.onClick();
  expect(onChange).not.toHaveBeenCalled();
  finishPrepare();
  expect(await pending).toEqual({ phase: 'handedOff' });
  expect(input.save).toHaveBeenCalledOnce();
  expect(input.start).toHaveBeenCalledOnce();
  expect(submitting).toBe(false);
});


it('backend credential login skips renderer writes and refreshes once even if the explicit activation later fails', async () => {
  const input = execution({ backendCredentials: true, verifyState: vi.fn(async () => true),
    start: vi.fn(async () => { throw { code: 'TAILSCALE_LOGIN_FAILED', message: 'credentialCommitUnknown' }; }) });
  expect(await executeTsLogin(input)).toEqual({ phase: 'failed', reason: 'credentialCommitUnknown' });
  for (const fn of [input.verifyState, input.logout, input.save, input.onSaved]) expect(fn).not.toHaveBeenCalled();
  expect(input.prepare).toHaveBeenCalledOnce();
  expect(input.start).toHaveBeenCalledOnce();
  expect(input.refresh).toHaveBeenCalledOnce();
  expect(input.cancel).toHaveBeenCalledOnce();
});

it('cancel before prepare completes cannot activate retained credentials or refresh an uninvoked transaction', async () => {
  let active = true;
  const input = execution({ backendCredentials: true, isActive: () => active, prepare: async () => { active = false; } });
  expect(await executeTsLogin(input)).toEqual({ phase: 'cancelled' });
  expect(input.start).not.toHaveBeenCalled();
  expect(input.refresh).not.toHaveBeenCalled();
  expect(input.cancel).toHaveBeenCalledOnce();
});
