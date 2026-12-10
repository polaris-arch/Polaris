import { isValidElement, type ReactElement } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const h = vi.hoisted(() => ({ state: [] as unknown[], refs: [] as Array<{ current: unknown }>, si: 0, ri: 0,
  effects: [] as Array<() => void | (() => void)> }));
vi.mock('react', async (original) => ({
  ...await original<typeof import('react')>(),
  useState: (initial: unknown) => {
    const i = h.si++;
    if (!(i in h.state)) h.state[i] = initial;
    return [h.state[i], (value: unknown) => { h.state[i] = value; }];
  },
  useRef: (initial: unknown) => { const i = h.ri++; return h.refs[i] ?? (h.refs[i] = { current: initial }); },
  useEffect: (effect: () => void | (() => void)) => { h.effects.push(effect); },
  useLayoutEffect: (effect: () => void | (() => void)) => { h.effects.push(effect); },
  useId: () => `settings-general-fixture-${h.ri++}`,
}));
vi.mock('react-i18next', async (original) => ({ ...await original<typeof import('react-i18next')>(),
  useTranslation: () => ({ t: (key: string) => key }), }));
vi.mock('@/ipc/api-client', () => ({ autoStartApi: { getStatus: vi.fn() },
  privacyApi: { hasPassword: vi.fn(), setPassword: vi.fn(), authMethod: vi.fn() }, }));
vi.mock('@/mobile/privacy-lock', async (original) => ({ ...await original<typeof import('@/mobile/privacy-lock')>(),
  submitSystemUnlock: vi.fn(), submitPrivacyUnlock: vi.fn(), lockPrivacyNow: vi.fn() }));
vi.mock('@/lib/error-handler', () => ({ toast: { error: vi.fn() } }));
await (await import('@/i18n')).i18nReady;
const { autoStartApi, privacyApi } = await import('@/ipc/api-client');
const { submitSystemUnlock } = await import('@/mobile/privacy-lock');
const { default: SettingsGeneral } = await import('./SettingsGeneral');

function render() { h.si = h.ri = 0; h.effects = [];
  return SettingsGeneral({ config: { autoPrivacyMode: true } as never, update: vi.fn(async () => {}) }); }
function nodes(node: unknown): ReactElement<Record<string, unknown>>[] {
  if (Array.isArray(node)) return node.flatMap(nodes);
  if (!isValidElement<Record<string, unknown>>(node)) return [];
  return [node, ...nodes(node.props.children)];
}
function text(node: unknown): string {
  if (Array.isArray(node)) return node.map(text).join('');
  if (isValidElement<Record<string, unknown>>(node)) return text(node.props.children);
  return typeof node === 'string' ? node : '';
}
function passwordRow() { return nodes(render()).find(node => node.props.label === 'settings.general.privacyPassword')!; }
function action(label: string) { return nodes(passwordRow()).find(node => text(node.props.children) === label && typeof node.props.onClick === 'function')!; }
async function settle() { await Promise.resolve(); await Promise.resolve(); }
beforeEach(() => { h.state = []; h.refs = []; h.effects = []; vi.resetAllMocks(); vi.mocked(autoStartApi.getStatus).mockResolvedValue(false);
  vi.mocked(privacyApi.authMethod).mockResolvedValue({ method: 'password', biometry: null }); });
afterEach(() => vi.restoreAllMocks());

it('shows retry only after an autostart read fails and keeps the last OS value on re-entry', async () => {
  const row = () => nodes(render()).find(node => node.props.label === 'settings.general.autoStartTitle')!;
  const switchValue = () => nodes(row()).find(node => typeof node.props.onChange === 'function')?.props.checked;
  vi.mocked(privacyApi.hasPassword).mockResolvedValue(false);
  vi.mocked(autoStartApi.getStatus).mockResolvedValueOnce(true);
  expect(text(row())).not.toContain('common.retry');
  const cleanups = h.effects.map(effect => effect());
  await settle();
  expect(switchValue()).toBe(true);
  cleanups.forEach(cleanup => { if (typeof cleanup === 'function') cleanup(); });

  h.state = []; h.refs = [];
  vi.mocked(autoStartApi.getStatus).mockRejectedValueOnce(new Error('OS read failed'));
  expect(switchValue()).toBe(true);
  expect(text(row())).not.toContain('common.retry');
  h.effects.forEach(effect => effect());
  await settle();
  expect(text(row())).toContain('common.retry');
  const retry = nodes(row()).find(node => typeof node.props.onClick === 'function')!;
  (retry.props.onClick as () => void)();
  await settle();
  expect(text(row())).not.toContain('common.retry');
  expect(switchValue()).toBe(false);
});

it('unknown and failed password reads cannot open a clear/set editor; retry reads actual unset and permits it', async () => {
  let fail!: (error: Error) => void;
  vi.mocked(privacyApi.hasPassword).mockImplementationOnce(() => new Promise((_resolve, reject) => { fail = reject; }));
  render(); h.effects.forEach(effect => effect());
  expect(passwordRow().props.desc).toBe('settings.general.privacyPasswordUnknown');
  expect(action('settings.general.privacyPasswordSetBtn').props.disabled).toBe(true);
  (action('settings.general.privacyPasswordSetBtn').props.onClick as () => void)();
  expect(nodes(render()).some(node => node.props.type === 'password')).toBe(false);
  fail(new Error('read failed')); await settle();
  expect(passwordRow().props.desc).toBe('settings.general.privacyPasswordReadFailed');
  expect(action('settings.general.privacyPasswordSetBtn').props.disabled).toBe(true);
  expect(privacyApi.setPassword).not.toHaveBeenCalled();

  vi.mocked(privacyApi.hasPassword).mockResolvedValueOnce(false);
  (action('common.retry').props.onClick as () => void)();
  expect(passwordRow().props.desc).toBe('settings.general.privacyPasswordUnknown');
  await settle();
  expect(passwordRow().props.desc).toBe('settings.general.privacyPasswordUnset');
  expect(action('settings.general.privacyPasswordSetBtn').props.disabled).toBe(false);
  (action('settings.general.privacyPasswordSetBtn').props.onClick as () => void)();
  expect(nodes(render()).some(node => node.props.type === 'password')).toBe(true);
  expect(privacyApi.setPassword).not.toHaveBeenCalled();
});

it('an existing password is reported as set; a late read after cleanup cannot change unknown state', async () => {
  vi.mocked(privacyApi.hasPassword).mockResolvedValueOnce(true);
  render(); h.effects.forEach(effect => effect()); await settle();
  expect(passwordRow().props.desc).toBe('settings.general.privacyPasswordSet');
  expect(action('settings.general.privacyPasswordChange').props.disabled).toBe(false);

  h.state = []; h.refs = [];
  let done!: (value: boolean) => void;
  vi.mocked(privacyApi.hasPassword).mockImplementationOnce(() => new Promise(resolve => { done = resolve; }));
  render(); const cleanups = h.effects.map(effect => effect());
  cleanups.forEach(cleanup => { if (typeof cleanup === 'function') cleanup(); });
  done(true); await settle();
  expect(passwordRow().props.desc).toBe('settings.general.privacyPasswordUnknown');
});

it.each([undefined, null, 'false'])('a malformed password status %s remains unknown without authorizing writes', async (value) => {
  vi.mocked(privacyApi.hasPassword).mockResolvedValueOnce(value as never);
  render(); h.effects.forEach(effect => effect()); await settle();
  expect(passwordRow().props.desc).toBe('settings.general.privacyPasswordReadFailed');
  expect(action('settings.general.privacyPasswordSetBtn').props.disabled).toBe(true);
  expect(privacyApi.setPassword).not.toHaveBeenCalled();
});

it('K1: enabling without a password asks for it twice, never saves an empty one, then system-authenticates before enabling', async () => {
  vi.mocked(privacyApi.hasPassword).mockResolvedValue(false);
  vi.mocked(privacyApi.authMethod).mockResolvedValue({ method: 'system', biometry: null });
  vi.mocked(privacyApi.setPassword).mockResolvedValue({ success: true });
  const update = vi.fn(async () => {});
  const view = () => { h.si = h.ri = 0; h.effects = [];
    return nodes(SettingsGeneral({ config: { autoPrivacyMode: false } as never, update })); };
  view(); h.effects.forEach(effect => effect()); await settle();
  expect(view().some(node => node.props.label === 'settings.general.privacyPassword')).toBe(false);
  const privacyRow = view().find(node => node.props.label === 'settings.general.autoPrivacyMode')!;
  const toggle = nodes(privacyRow).find(node => typeof node.props.onChange === 'function')!;
  expect(toggle.props.disabled).toBe(false);
  (toggle.props.onChange as (v: boolean) => void)(true);
  const fields = () => view().filter(node => node.props.type === 'password');
  expect(fields().map(node => node.props['aria-label']))
    .toEqual(['settings.general.privacyPasswordNew', 'settings.general.privacyPasswordRepeat']);
  const save = () => (view().find(node => text(node.props.children) === 'common.save'
    && typeof node.props.onClick === 'function')!.props.onClick as () => void)();
  const type = (index: number, value: string) =>
    (fields()[index].props.onChange as (e: unknown) => void)({ currentTarget: { value } });

  save(); await settle();
  expect(text(view())).toContain('privacy.enterPassword');
  type(0, 'secret'); type(1, 'other'); save(); await settle();
  expect(text(view())).toContain('settings.general.privacyPasswordMismatch');
  expect(privacyApi.setPassword).not.toHaveBeenCalled();

  type(1, 'secret'); save(); await settle();
  expect(privacyApi.setPassword).toHaveBeenCalledWith('secret', undefined);
  expect(update).not.toHaveBeenCalled();
  expect(submitSystemUnlock).toHaveBeenCalledWith('privacy.authReasonToggle', expect.any(Function));
  (vi.mocked(submitSystemUnlock).mock.calls[0][1])('canceled');
  expect(update).not.toHaveBeenCalled();
  (vi.mocked(submitSystemUnlock).mock.calls[0][1])('unlocked');
  expect(update).toHaveBeenCalledWith({ autoPrivacyMode: true });
});

it('with the lock off, only an existing password gets a clear action that sends the current password with an empty one', async () => {
  vi.mocked(privacyApi.hasPassword).mockResolvedValue(true);
  const view = () => { h.si = h.ri = 0; h.effects = [];
    return nodes(SettingsGeneral({ config: { autoPrivacyMode: false } as never, update: vi.fn(async () => {}) })); };
  const row = () => view().find(node => node.props.label === 'settings.general.privacyPassword');
  view(); h.effects.forEach(effect => effect());
  expect(row(), 'unknown status must not offer clearing').toBeUndefined();
  await settle();
  expect(row()!.props.desc).toBe('settings.general.privacyPasswordClearHint');
  const clear = () => (nodes(row()).find(node => text(node.props.children) === 'settings.general.privacyPasswordClear'
    && typeof node.props.onClick === 'function')!.props.onClick as () => void)();
  clear();
  const fields = () => view().filter(node => node.props.type === 'password');
  expect(fields().map(node => node.props['aria-label'])).toEqual(['settings.general.privacyPasswordCurrent']);
  (fields()[0].props.onChange as (e: unknown) => void)({ currentTarget: { value: 'bad' } });
  const logError = vi.spyOn(console, 'error').mockImplementation(() => {});
  for (const [diagnostic, messageKey] of [
    [Object.assign(new Error('raw password rejection'), { code: 'PRIVACY_WRONG_PASSWORD' }), 'privacy.wrongPassword'],
    [new Error('raw save failure'), 'common.saveFailed'],
  ] as const) {
    vi.mocked(privacyApi.setPassword).mockRejectedValueOnce(diagnostic);
    clear(); await settle();
    expect(privacyApi.setPassword).toHaveBeenLastCalledWith('', 'bad');
    expect(nodes(row()).filter(node => node.props.role === 'alert').map(node => text(node))).toEqual([messageKey]);
    expect(text(row())).not.toContain(diagnostic.message);
    expect(logError).toHaveBeenLastCalledWith(expect.any(String), diagnostic);
  }

  (fields()[0].props.onChange as (e: unknown) => void)({ currentTarget: { value: 'right' } });
  vi.mocked(privacyApi.setPassword).mockResolvedValueOnce({ success: true });
  clear(); await settle();
  expect(privacyApi.setPassword).toHaveBeenLastCalledWith('', 'right');
  expect(row(), 'cleared: the row goes away, enabling falls back to set-then-enable').toBeUndefined();
});
