import { beforeEach, expect, it, vi } from 'vitest';

const h = vi.hoisted(() => ({ state: [] as unknown[], refs: [] as Array<{ current: unknown }>, si: 0, ri: 0 }));
vi.mock('react', async (original) => ({
  ...await original<typeof import('react')>(),
  useState: (initial: unknown) => {
    const i = h.si++;
    if (!(i in h.state)) h.state[i] = initial;
    return [h.state[i], (value: unknown) => { h.state[i] = typeof value === 'function' ? value(h.state[i]) : value; }];
  },
  useRef: (initial: unknown) => { const i = h.ri++; return h.refs[i] ?? (h.refs[i] = { current: initial }); },
  useEffect: () => {},
  useSyncExternalStore: (_subscribe: unknown, getSnapshot: () => unknown) => getSnapshot(),
}));
const translate = vi.hoisted(() => (key: string) => `translated:${key}`);
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: translate }) }));
vi.mock('@/i18n', () => ({ default: { t: translate } }));
vi.mock('@/ipc/api-client', () => ({ updateApi: { check: vi.fn(), clearPortableHandoff: vi.fn(), skip: vi.fn() }, versionApi: {} }));
vi.mock('../../dialogs/dialog-store', () => ({ useDialogStore: (selector: (s: unknown) => unknown) => selector({ open: vi.fn(), close: vi.fn() }) }));
vi.mock('../../layout/app-update-banner', async (original) => {
  const banner = await original<typeof import('../../layout/app-update-banner')>();
  return { ...banner, markAppVersionSkipped: vi.fn(banner.markAppVersionSkipped) };
});
vi.mock('@/lib/error-handler', () => ({ toast: { error: vi.fn() } }));
const { updateApi } = await import('@/ipc/api-client');
const { toast } = await import('@/lib/error-handler');
const { markAppVersionSkipped } = await import('../../layout/app-update-banner');
const { useAppUpdate } = await import('./use-app-update');
function render(includePrerelease = false) { h.si = h.ri = 0; return useAppUpdate(includePrerelease); }
function manual() { render(); h.state[0] = 'manual'; h.state[9] = true; return render(); }
beforeEach(() => { h.state = []; h.refs = []; vi.clearAllMocks(); });
it('failed durable skip keeps the offered version actionable and only hides it after a successful retry', async () => {
  vi.mocked(updateApi.check).mockResolvedValueOnce({
    hasUpdate: true,
    updateInfo: {
      version: 'v1.2.3',
      title: 'v1.2.3',
      releaseNotes: '',
      downloadUrl: 'https://example.test/update',
      fileName: 'update.zip',
      fileSize: 1,
      publishedAt: '',
      isPrerelease: false,
    },
  });
  await render().checkUpdate();
  const api = render();
  vi.mocked(updateApi.skip).mockRejectedValueOnce(new Error('write failed'));
  await api.skipVersion();
  expect(render().us).toBe('available');
  expect(render().updateInfo?.version).toBe('v1.2.3');
  expect(markAppVersionSkipped).not.toHaveBeenCalled();
  expect(toast.error).toHaveBeenCalledWith('translated:mobileSettings.update.skipFailedPlain');

  let saved!: () => void;
  // update_skip succeeds with ok_void; the IPC client unwraps it to undefined.
  vi.mocked(updateApi.skip).mockImplementationOnce(() => new Promise((resolve) => {
    saved = () => resolve(undefined as never);
  }));
  const retry = render().skipVersion();
  expect(render().us).toBe('available');
  expect(markAppVersionSkipped).not.toHaveBeenCalled();
  saved(); await retry;
  expect(updateApi.skip).toHaveBeenNthCalledWith(2, 'v1.2.3');
  expect(markAppVersionSkipped).toHaveBeenCalledExactlyOnceWith('v1.2.3');
  expect(render().us).toBe('idle');
  expect(render().noUpdate).toBe(true);
  expect(render(true).noUpdate).toBe(false);
});
it('passes display facts to the actual card owner result, not action or recovery data', async () => {
  render();
  h.state[1] = '1.1.0';
  h.state[6] = '/fixture/private-download';
  h.state[11] = { archive: '/fixture/private-handoff', completionUnverified: true };
  const release = {
    version: 'v1.2.3',
    title: 'release title',
    releaseNotes: 'shown notes',
    downloadUrl: 'https://example.test/private-update',
    fileName: 'fixture.zip',
    fileSize: 37,
    publishedAt: '2026-12-22T00:00:00Z',
    isPrerelease: true,
    sha256: 'a'.repeat(64),
  };
  vi.mocked(updateApi.check).mockResolvedValueOnce({ hasUpdate: true, updateInfo: release });
  await render().checkUpdate();
  const view = render();
  expect(view.appVersion).toBe('1.1.0');
  expect(view.updateInfo).toStrictEqual({
    version: 'v1.2.3', isPrerelease: true, publishedAt: release.publishedAt,
    fileSize: 37, releaseNotes: 'shown notes',
  });
  expect(view.releaseDigestMissing).toBe(false);
  expect(JSON.stringify(view)).not.toMatch(/private-handoff|private-download|private-update|fixture\.zip|"sha256"/);
});
it('only shows a completed no-update check in the channel that was checked', async () => {
  const stable = render();
  expect(stable.us).toBe('idle');
  expect(stable.noUpdate).toBe(false);
  let finishCheck!: () => void;
  vi.mocked(updateApi.check).mockImplementationOnce(() => new Promise((resolve) => {
    finishCheck = () => resolve({ hasUpdate: false });
  }));
  const deferred = stable.checkUpdate();
  expect(render(true).us).toBe('checking');
  finishCheck();
  await deferred;
  expect(render(true).noUpdate).toBe(false);
  expect(render().noUpdate).toBe(true);
});
it.each(['checkUpdate', 'reinstallCurrent'] as const)('%s uses a check failure message before downloading', async (action) => {
  const api = render();
  vi.mocked(updateApi.check).mockRejectedValueOnce(new Error('network down'));
  await api[action]();
  expect(render()).toMatchObject({ us: 'error', errMsg: 'translated:mobileSettings.update.checkFailedPlain' });
});
it.each([false, true])('ordinary check with network failure=%s does not dismiss unconfirmed handoff', async (failed) => {
  const api = manual();
  if (failed) vi.mocked(updateApi.check).mockRejectedValue(new Error('offline'));
  else vi.mocked(updateApi.check).mockResolvedValue({ hasUpdate: false });
  await api.checkUpdate();
  expect(updateApi.clearPortableHandoff).not.toHaveBeenCalled();
  expect(render().manualCompletionUnverified).toBe(true);
});
it('failed durable dismissal keeps the manual card and allows an explicit retry before checking', async () => {
  let api = manual();
  vi.mocked(updateApi.clearPortableHandoff).mockRejectedValueOnce({ code: 'portableReminderClearFailed' });
  await api.discardPortableAndCheck();
  expect(render().us).toBe('manual');
  expect(render().manualCompletionUnverified).toBe(true);
  expect(render().clearingPortable).toBe(false);
  expect(updateApi.check).not.toHaveBeenCalled();
  expect(toast.error).toHaveBeenCalledWith('translated:settings.update.portableReminderClearFailed');
  vi.mocked(updateApi.clearPortableHandoff).mockResolvedValueOnce(undefined);
  vi.mocked(updateApi.check).mockRejectedValueOnce(new Error('offline'));
  api = render(); await api.discardPortableAndCheck();
  expect(updateApi.clearPortableHandoff).toHaveBeenCalledTimes(2);
  expect(updateApi.check).toHaveBeenCalledTimes(1);
  expect(render().manualCompletionUnverified).toBe(false);
  expect(render().us).toBe('error'); // Explicit dismissal stays committed even if the subsequent check fails.
});
it('same-render duplicate dismissals cannot issue two disk mutations or check before durable success', async () => {
  const api = manual();
  let done!: () => void;
  vi.mocked(updateApi.clearPortableHandoff).mockImplementationOnce(() => new Promise<void>((resolve) => { done = resolve; }));
  vi.mocked(updateApi.check).mockResolvedValue({ hasUpdate: false });
  const first = api.discardPortableAndCheck();
  await api.discardPortableAndCheck();
  expect(updateApi.clearPortableHandoff).toHaveBeenCalledTimes(1);
  expect(updateApi.check).not.toHaveBeenCalled();
  expect(render().clearingPortable).toBe(true);
  done(); await first;
  expect(updateApi.check).toHaveBeenCalledTimes(1);
  expect(render().clearingPortable).toBe(false);
});
