import { chromium, type Browser } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import path from 'node:path';
import zhCN from '@/i18n/locales/zh-CN.json';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

// The app-level IPC feed and the actual mobile panel share a browser instance. Synthetic URLs
// and a local API replacement avoid opening a real browser or contacting a control server.
const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { api, unlockApi } from '/src/ipc';
import { useAppStore } from '/src/store/app-store';
import { useMobileFormStore } from '/src/mobile/forms/form-store';
import { useDialogStore } from '/src/components/dialogs/dialog-store';
import { useTailscaleLoginProgressStore } from '/src/store/use-tailscale-login-progress-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { configBaseVersion } from '/src/lib/staged-config';
import { TsLoginPanel } from '/src/mobile/forms/TsLoginPanel';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { ConfirmPanel } from '/src/mobile/forms/ConfirmPanel';
import { startMobileAppWiring } from '/src/mobile/app-wiring';
import i18n, { i18nReady } from '/src/i18n';
import { resolveConfirmText } from '/src/domain/confirm-text';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
import '/src/mobile/screens/rules/rules-redesign.css';
import '/src/mobile/connections/connections-redesign.css';
await i18nReady;
const mode = new URLSearchParams(location.search).get('mode');
const clearSettingsMode = mode?.startsWith('retained-credential-settings-');
if (mode?.startsWith('ios')) document.documentElement.dataset.mobileOs = 'ios';
if (mode?.startsWith('android-switch') || mode?.startsWith('android-stop-retained')) document.documentElement.dataset.mobileOs = 'android';
const heldDesktop = mode === 'desktop-switch-held' || mode === 'credential-settings-logout-held';
const listeners = new Map();
const on = name => fn => { const set = listeners.get(name) || new Set(); listeners.set(name, set); set.add(fn); return () => set.delete(fn); };
const bus = (domain, names) => { for (const name of names) api[domain][name] = on(name); };
bus('proxy', ['onStarted','onStopped','onLifecycle','onError','onInvalidNodes','onTailscaleStatus','onTailscaleAuth','onTailscaleLoginProgress','onMeshLoginFallback','onAutoNodeSwitched']);
api.proxy.onPendingChanges = async fn => on('onPendingChanges')(fn);
bus('vpn', ['onOpenVpnStatus']);
bus('subscription', ['onUpdateProgress','onAutoUpdate']);
bus('config', ['onEnterPrivacyMode','onExitPrivacyMode']);
bus('ipInfo', ['onUpdated']);
api.server.onTaildropTaskUpdated = async fn => on('onTaildropTaskUpdated')(fn);
for (const name of ['onProgress','onUpdated','onInvalidated']) unlockApi[name] = on(name);
api.proxy.getPendingChanges = async () => ({ added: [], modified: [], removed: [], restartDeferred: false });
api.vpn.getStatus = async () => ({ connected: false, openConnect: [], openVpn: [] });
api.config.getPrivacyMode = async () => false;
api.ipInfo.peek = async () => ({ direct: null, proxy: null, updatedAt: 0, revision: 0 });
unlockApi.get = async () => null;
api.subscription.onCreateProgressReady = async fn => on('onCreateProgressReady')(fn);
api.subscription.createList = async () => [];
api.server.taildropTasks = async () => [];
api.server.tailscaleStateExists = async () => {
  if (mode === 'state-read-fail') throw Error('state unavailable');
  return { 'ts-1': mode === 'state-true' || mode === 'state-switch' || mode === 'ios-existing' || mode === 'ios-settings' || mode?.startsWith('ios-replace') || mode?.startsWith('android-switch') || heldDesktop };
};
const test = window.__tsTest = { opens: [], cancels: [], starts: 0, saves: 0, prepares: 0, logouts: 0, releasePrepare: null, releaseStart: null, releaseSave: null, releaseProgress: null, holdProgress: false, failProgress: false, receipt: null, mode, mainStarts: 0, mainStops: 0, progressQueries: [], receipts: {}, refreshes: 0, backendSaved: null, request: null };
api.proxy.start = async () => { test.mainStarts++; };
api.proxy.stop = async () => { test.mainStops++; };
if (heldDesktop) {
  const context = { selectedServerId: null, selectionIntentGeneration: 3 };
  test.expectedStops = [];
  api.proxy.getStatus = async () => test.mainStops === 0
    ? { running: true, starting: false, pid: 9, startTime: 5, mainGeneration: 7, ownedStopContext: context }
    : { running: false, starting: false, mainGeneration: 8, ownedStopContext: context };
  api.proxy.stopExpected = async expected => {
    if (expected.expectedMainGeneration !== 7 || expected.expectedSelectedServerId !== null
      || expected.expectedSelectionIntentGeneration !== 3) throw Error('UNEXPECTED_FIXTURE_STOP_OWNER');
    test.expectedStops.push(expected);
    test.mainStops++;
    return { kind: 'stopped', expectedMainGeneration: 7, stopMainGeneration: 8 };
  };
}
// A stopped proxy is positive proof that nothing holds the node: no notice in these modes.
if (mode === 'android-switch' || mode === 'ios-settings') api.proxy.getStatus = async () => ({ running: false, starting: false });
if (mode?.startsWith('android-switch-') || mode?.startsWith('android-stop-retained')) api.proxy.getStatus = async () => mode?.endsWith('-restarted') ? { running: false, starting: false, mainGeneration: 8 } : ({ running: true, starting: mode?.endsWith('-starting'), pid: 9, startTime: 5, mainGeneration: 7 });
if (mode === 'android-switch-unknown') api.proxy.getStatus = async () => { throw new Error('proxy status unavailable'); };
api.server.tailscaleLoginProgress = async (serverId, attemptId) => {
  test.progressQueries.push([serverId,attemptId]);
  if (test.holdProgress) await new Promise(resolve => { test.releaseProgress = resolve; });
  if (test.failProgress) throw new Error('RECEIPT_READ_FAILED');
  if (test.receipts[attemptId]) return test.receipts[attemptId];
  return test.receipt?.serverId === serverId && test.receipt?.attemptId === attemptId ? test.receipt : null;
};
api.server.tailscaleGetStatus = async () => {
  if (mode === 'android-switch-unknown') throw new Error('status unavailable');
  if (mode?.startsWith('android-switch-') || mode?.startsWith('android-stop-retained')) {
    const absent = mode?.endsWith('-empty') || mode?.endsWith('-other');
    return { connected: true, statuses: [], mainCoreHold: mode?.endsWith('-legacy') ? undefined : {
      mainGeneration: mode?.endsWith('-restarted') ? 9 : mode?.endsWith('-stale') ? 6 : 7,
      serverIds: absent ? (mode?.endsWith('-other') ? ['other'] : []) : ['ts-1'] } };
  }
  return (mode?.startsWith('main') && test.starts > 0)
    ? { connected: true, statuses: [{ serverId: 'ts-1', backendState: 'Running', loggedIn: true,
        expired: false, peers: [], tailscaleIPs: [], canShareFiles: false,
        waitingFileCount: 0, receivingFileCount: 0, unreadFileCount: 0 }] }
    : { connected: false, statuses: [] };
};
api.system.openExternal = async url => { test.opens.push(url); };
test.preparedForms = [];
api.server.tailscaleLoginPrepare = async (serverId, attemptId, formId) => {
  const prepared = { serverId, attemptId, formId };
  const hold = test.holdPrepare;
  test.prepares++;
  if (hold === 'registered') test.preparedForms.push(prepared);
  if (mode === 'prepare' || mode?.includes('retained-prepare') || hold) {
    await new Promise(resolve => { test.releasePrepare = resolve; });
  }
  // An attempt cancelled before native Prepare reached the registry cannot register later.
  if (hold === 'registered' || (hold && test.cancels.some(([, id]) => id === attemptId))) return;
  test.preparedForms.push(prepared);
};
api.server.tailscaleLogout = async () => {
  if (heldDesktop && test.mainStops === 0) throw { code: 'TAILSCALE_LOGOUT_MAIN_CORE' };
  test.logouts++;
};
test.discards = [];
api.server.tailscaleLoginCancel = async (serverId, attemptId, discardProvisionalProfile) => {
  test.cancels.push([serverId,attemptId]);
  if (!discardProvisionalProfile) return;
  test.discards.push([serverId, attemptId]);
  if (mode === 'add-racing') await new Promise(resolve => { test.releaseCancel = resolve; });
  const prepared = test.preparedForms.at(-1);
  if (test.provisionalForm?.serverId !== serverId || prepared?.attemptId !== attemptId
    || prepared.formId !== test.provisionalForm.formId || test.authorizedNatively) return;
  useAppStore.setState({ servers: [server], config: { servers: [server], subscriptions: [], selectedServerId: null } });
};
test.deletes = [];
api.server.delete = async id => { test.deletes.push(id); };
api.server.addTailscaleLoginProfile = async (next, attemptId) => {
  test.saves++;
  test.provisionalForm = test.preparedForms.at(-1);
  if (test.provisionalForm.attemptId !== attemptId) throw Error('Add must carry its exact Prepare');
  useAppStore.setState({ servers: [server, next], config: { servers: [server, next], subscriptions: [], selectedServerId: null } });
  return 'saved';
};
api.server.tailscaleLogin = async (node, request) => {
  test.starts++;
  test.startRequest = { serverId: node.id, attemptId: request.attemptId };
  test.request = request;
  test.candidate = node;
  if (mode?.includes('retained') && !mode.includes('settings')) {
    test.backendSaved = { ...node, tailscaleSettings: { ...node.tailscaleSettings, authKey: 'synthetic-activated', retainedAuthKeyAvailable: true, tailscaleCredentialRevision: 'revision-B' } };
    if (mode.includes('retained-error')) throw { code: 'TAILSCALE_LOGIN_FAILED', message: 'credentialCommitUnknown' };
    return { started: true };
  }
  if (mode?.startsWith('ios-replace') || mode === 'ios-settings') {
    test.backendSaved = node;
    test.emit('onTailscaleLoginProgress', { ...test.startRequest, phase: 'stoppingConnection', url: null });
    await new Promise(resolve => { test.releaseStart = resolve; });
    if (mode === 'ios-replace-error') throw { code: 'TAILSCALE_LOGIN_FAILED', message: new URLSearchParams(location.search).get('reason') || 'nativeRetirementUnknown' };
    if (mode === 'ios-replace-permission') throw { code: 'IOS_VPN_PERMISSION_DENIED', message: 'PRIVATE_TOKEN' };
    if (mode === 'ios-replace-cancel') return { started: false, reason: 'cancelled' };
    return { started: false, reason: 'inMainCore' };
  }
  if (mode === 'ios-existing') throw { code: 'TAILSCALE_IDENTITY_RETIREMENT_REQUIRED' };
  if (mode === 'ios-pending') {
    test.emit('onTailscaleLoginProgress', { ...test.startRequest, phase: 'preparingConnection' });
    await new Promise(resolve => { test.releaseStart = resolve; });
    return { started: false, reason: 'inMainCore' };
  }
  if (mode?.startsWith('main')) {
    test.emit('onTailscaleLoginProgress', { ...test.startRequest, phase: 'mainCore', mainGeneration: 7, identityEpoch: 'epoch-A' });
  }
  if (mode === 'early-start') await new Promise(resolve => { test.releaseStart = resolve; });
  if (mode?.startsWith('main')) return { started: false, reason: 'inMainCore',
    configurationPending: mode === 'main-pending' };
  return { started: true };
};
const server = { id: 'ts-1', name: 'Tailscale', protocol: 'tailscale', address: '', port: 0, tailscaleSettings: mode?.includes('retained') ? { retainedAuthKeyAvailable: !mode.includes('mismatch'), tailscaleCredentialRevision: 'revision-A' }
  : mode?.includes('active-credential') ? { authKey: 'synthetic-active', tailscaleCredentialRevision: 'revision-A' } : {} };
useStagedConfigStore.setState({ entries: [], enabled: true });
useAppStore.setState({ servers: [server], selectedServerId: null, config: { servers: [server], subscriptions: [], selectedServerId: null },
  refreshProxyStatus: async () => {}, loadConfig: async () => {
    test.refreshes++;
    if (test.backendSaved) useAppStore.setState({ servers: [test.backendSaved], selectedServerId: null, config: { servers: [test.backendSaved], subscriptions: [], selectedServerId: null } });
  } });
// The real config synchronizer also needs the same explicit selection context.
api.config.get = async () => useAppStore.getState().config;
api.server.update = async (next, attemptId) => {
  test.saves++;
  if (mode === 'add-corrected') {
    if (test.preparedForms.at(-1).attemptId !== attemptId) throw Error('Correction must carry its exact Prepare');
    test.correctedAttemptId = attemptId;
  }
  if (next.tailscaleCredentialIntent) {
    next = { ...next, tailscaleSettings: { ...next.tailscaleSettings } };
    delete next.tailscaleCredentialIntent; delete next.tailscaleSettings.authKey;
  }
  if (mode === 'delayed-save') await new Promise(resolve => { test.releaseSave = resolve; });
  useAppStore.setState({ servers: [next], config: { servers: [next], subscriptions: [], selectedServerId: null } });
};
if (clearSettingsMode) {
  useStagedConfigStore.getState().hydrate(useAppStore.getState().config);
  api.config.setStagedPending = async () => {};
  test.configSaves = [];
  api.config.save = async (candidate, deferRestart, version, autoApply, hotOnly) => {
    const disk = await api.config.get();
    const next = candidate.servers[0];
    const intent = next?.tailscaleCredentialIntent;
    if (!deferRestart || !autoApply || !hotOnly || version !== configBaseVersion(disk)
      || next?.id !== server.id || intent?.action !== 'clear') {
      throw new Error('Expected a prospective clear for the saved Tailscale node');
    }
    test.configSaves.push(next);
    if (intent.expectedCredentialRevision !== disk.servers[0].tailscaleSettings.tailscaleCredentialRevision) {
      throw { message: 'credentialRevisionChanged' };
    }
    if (mode === 'retained-credential-settings-staged') return { status: 'needsManual' };
    if (mode === 'retained-credential-settings-fail') return { status: 'retryable' };
    const saved = { ...next, tailscaleSettings: { ...next.tailscaleSettings } };
    delete saved.tailscaleCredentialIntent;
    delete saved.tailscaleSettings.tailscaleCredentialRevision;
    const savedConfig = { ...candidate, servers: [saved] };
    return { status: 'saved', config: savedConfig, version: configBaseVersion(savedConfig) };
  };
  test.savedRevision = () => useStagedConfigStore.getState().latestSavedConfig.servers[0].tailscaleSettings.tailscaleCredentialRevision;
}
if (mode === 'retained-credential-settings-staged') useAppStore.setState({ proxyStatus: { running: true } });
test.staged = () => useStagedConfigStore.getState().entries;
test.resetDraft = () => useStagedConfigStore.getState().reset();
test.setRevision = revision => {
  const current = useAppStore.getState().servers[0];
  const next = { ...current, tailscaleSettings: { ...current.tailscaleSettings, tailscaleCredentialRevision: revision } };
  const config = { servers: [next], subscriptions: [], selectedServerId: null };
  useAppStore.setState({ servers: [next], config });
  if (clearSettingsMode) useStagedConfigStore.getState().hydrate(config);
};
const off = startMobileAppWiring(key => key);
test.emit = (name, payload) => { for (const fn of listeners.get(name) || []) fn(payload); };
test.attempt = (id = 'ts-1') => useTailscaleLoginProgressStore.getState().attempts[id];
test.candidatePresent = () => useAppStore.getState().servers.some(server => server.id === test.candidate.id);
test.begin = id => useTailscaleLoginProgressStore.getState().begin('ts-1', id);
test.authUrl = () => useAppStore.getState().tailscaleAuthUrls['ts-1'];
test.initiated = () => useAppStore.getState().tailscaleLoginInitiated['ts-1'];
test.stop = off;
test.forms = () => useMobileFormStore.getState().stack.map(({instanceId,kind}) => ({instanceId,kind}));
test.closeForms = () => useMobileFormStore.getState().closeAll();
test.reopen = () => useMobileFormStore.getState().open({kind:'ts-login',serverId:'ts-1'});
test.topConfirm = () => { const entry = (heldDesktop ? useDialogStore : useMobileFormStore).getState().stack.at(-1); return entry?.kind === 'confirm'
  ? { ...entry.payload, title: resolveConfirmText(entry.payload.title, i18n.t), message: resolveConfirmText(entry.payload.message, i18n.t) } : null; };
function Host() {
  const stack = useMobileFormStore(s => s.stack);
  if (mode?.includes('retained-prepare')) return <MobileFormHost />;
  if (mode === 'ios-settings' || mode?.includes('credential-settings')) return <MobileFormHost />;
  return stack.map(form => form.kind === 'ts-login'
    ? <TsLoginPanel key={form.instanceId} instanceId={form.instanceId} serverId={form.serverId} replaceIdentity={mode?.startsWith('ios-replace') || mode === 'state-switch' || mode?.startsWith('android-switch') || mode === 'desktop-switch-held'} /> : form.kind === 'confirm'
      ? <ConfirmPanel key={form.instanceId} instanceId={form.instanceId} payload={form.payload} /> : null);
}
useMobileFormStore.getState().open({kind:mode === 'ios-settings' || mode?.includes('credential-settings') ? 'ts-settings' : 'ts-login', serverId:mode?.startsWith('add') ? undefined : 'ts-1'});
createRoot(document.getElementById('root')).render(<main className="mobile-root"><Host /><MobileToaster /></main>);
`;
const desktopEntry = entry.replace(
  "import { TsLoginPanel } from '/src/mobile/forms/TsLoginPanel';",
  "import { TsLoginDialog as TsLoginPanel } from '/src/components/dialogs/TsLoginDialog';\nimport { TsSettingsDialog as DesktopSettings } from '/src/components/dialogs/TsSettingsDialog';\nimport '/src/styles/index.css';",
).replace("import { useMobileFormStore } from '/src/mobile/forms/form-store';", '')
  .replace("import { ConfirmPanel } from '/src/mobile/forms/ConfirmPanel';", "import { ConfirmDialog as ConfirmPanel } from '/src/components/dialogs/ConfirmDialog';")
  .replace('(heldDesktop ? useDialogStore : useMobileFormStore)', 'useDialogStore')
  .replaceAll('useMobileFormStore', 'useDialogStore').replace("if (mode === 'ios-settings' || mode?.includes('credential-settings')) return <MobileFormHost />;", "if (mode?.includes('credential-settings')) return <DesktopSettings serverId=\"ts-1\" />; if (mode === 'ios-settings') return <MobileFormHost />;");

let server: ViteDevServer;
let browser: Browser;
let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile TS attempt lifecycle in real Chromium', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0, strictPort: false }, plugins: [{
      name: 'ts-login-browser-fixture',
      resolveId(id) { if (id === '/ts-login-fixture.tsx' || id === '/ts-desktop-fixture.tsx') return id; },
      load(id) { if (id === '/ts-login-fixture.tsx') return entry; if (id === '/ts-desktop-fixture.tsx') return desktopEntry; },
      configureServer(vite) { vite.middlewares.use('/__ts-login', async (_req, res) => {
        const html = await vite.transformIndexHtml('/__ts-login', '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/ts-login-fixture.tsx"></script></html>');
        res.setHeader('Content-Type', 'text/html'); res.end(html);
      }); vite.middlewares.use('/__ts-desktop', async (_req, res) => {
        const html = await vite.transformIndexHtml('/__ts-desktop', '<html lang="zh-CN"><div id="root"></div><script type="module" src="/ts-desktop-fixture.tsx"></script></html>');
        res.setHeader('Content-Type', 'text/html'); res.end(html);
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (typeof address !== 'object' || !address) throw new Error('Vite did not bind');
    origin = `http://127.0.0.1:${address.port}`;
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  it.each(['retained', 'android-retained', 'ios-retained'])('%s offers explicit reuse without filling a secret or treating it as authorization', async mode => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=${mode}`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      const reuse = page.getByRole('button', { name: '使用已保存密钥', exact: true });
      expect(await reuse.getAttribute('aria-pressed')).toBe('false');
      expect(await page.locator('#mts-authkey').inputValue()).toBe('');
      await page.locator('.m-form-foot .primary').click();
      expect(await page.evaluate(() => (window as any).__tsTest.starts)).toBe(0);
      await reuse.click();
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.refreshes === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { prepares: t.prepares, starts: t.starts, saves: t.saves, logouts: t.logouts, mainStarts: t.mainStarts,
          request: t.request, candidate: t.candidate.tailscaleSettings };
      })).toEqual({ prepares: 1, starts: 1, saves: 0, logouts: 0, mainStarts: 0,
        request: { attemptId: expect.any(String), mode: 'authkey', replaceIdentity: false, reuseRetainedAuthKey: true, expectedCredentialRevision: 'revision-A' }, candidate: {} });
      expect(await page.getByText('授权已完成', { exact: true }).count()).toBe(0);
      expect(await page.locator('#mts-authkey').inputValue()).toBe('');
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s sends a new key through the backend without pre-saving even for active-only issuer edits', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}?mode=active-credential`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      await page.locator(endpoint === '__ts-login' ? '#mts-authkey' : '#ts-authkey').fill('synthetic-new');
      await page.locator(endpoint === '__ts-login' ? '#mts-control-url' : '#ts-login-control-url').fill('https://new-issuer.example');
      await page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { saves: t.saves, logouts: t.logouts, revision: t.request.expectedCredentialRevision,
          key: t.candidate.tailscaleSettings.authKey, issuer: t.candidate.tailscaleSettings.controlUrl, reuse: t.request.reuseRetainedAuthKey };
      })).toEqual({ saves: 0, logouts: 0, revision: 'revision-A', key: 'synthetic-new', issuer: 'https://new-issuer.example', reuse: false });
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s clears explicit reuse when the issuer or entered key changes, and captures the selected revision', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}?mode=retained`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      const reuse = page.getByRole('button', { name: '使用已保存密钥', exact: true });
      const input = page.locator(endpoint === '__ts-login' ? '#mts-authkey' : '#ts-authkey');
      const issuer = page.locator(endpoint === '__ts-login' ? '#mts-control-url' : '#ts-login-control-url');
      await reuse.click();
      await input.fill('synthetic-new');
      expect(await reuse.getAttribute('aria-pressed')).toBe('false');
      await reuse.click();
      expect(await input.inputValue()).toBe('');
      await issuer.fill('https://other.example');
      expect(await reuse.count()).toBe(0);
      await page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').click();
      expect(await page.evaluate(() => (window as any).__tsTest.starts)).toBe(0);
      await issuer.fill(''); await reuse.click();
      await page.evaluate(() => (window as any).__tsTest.setRevision('revision-B'));
      await page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => (window as any).__tsTest.request.expectedCredentialRevision)).toBe('revision-A');
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s keeps clear reachable after logout for an issuer-mismatched retained key, with one confirmed intent', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}?mode=retained-credential-settings-mismatch`);
      const clear = page.getByRole('button', { name: '清除', exact: true });
      await clear.click();
      expect(await page.evaluate(() => (window as any).__tsTest.configSaves)).toEqual([]);
      await page.getByRole('button', { name: '再点一次以清除', exact: true }).click();
      expect(await page.getByText('待清除（保存后生效）', { exact: true }).count()).toBe(1);
      await page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').click();
      await page.waitForFunction(() => {
        const t = (window as any).__tsTest;
        return t.configSaves.length === 1 && t.savedRevision() === undefined;
      });
      expect(await page.evaluate(() => { const t = (window as any).__tsTest; return { saves: t.saves, intent: t.configSaves[0].tailscaleCredentialIntent,
        metadata: t.configSaves[0].tailscaleSettings.retainedAuthKeyAvailable, logouts: t.logouts, starts: t.starts }; })).toEqual({
          saves: 0, intent: { action: 'clear', expectedCredentialRevision: 'revision-A' }, metadata: undefined, logouts: 0, starts: 0 });
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s stages the exact captured clear token and never refreshes it after a failed save', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}?mode=retained-credential-settings-staged`);
      await page.getByRole('button', { name: '清除', exact: true }).click();
      await page.getByRole('button', { name: '再点一次以清除', exact: true }).click();
      const save = page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow');
      await save.click();
      await page.waitForFunction(() => (window as any).__tsTest.staged().length === 1);
      expect(await page.evaluate(() => { const t = (window as any).__tsTest; return { saves: t.saves, plans: t.configSaves.length,
        intent: t.staged()[0].nextValue.tailscaleCredentialIntent,
        metadata: t.staged()[0].nextValue.tailscaleSettings.retainedAuthKeyAvailable }; })).toEqual({ saves: 0, plans: 1,
          intent: { action: 'clear', expectedCredentialRevision: 'revision-A' }, metadata: undefined });
      await page.evaluate(() => (window as any).__tsTest.resetDraft());
      await page.goto(`${origin}/${endpoint}?mode=retained-credential-settings-fail`);
      await page.getByRole('button', { name: '清除', exact: true }).click();
      await page.getByRole('button', { name: '再点一次以清除', exact: true }).click();
      await save.click();
      await page.waitForFunction(() => (window as any).__tsTest.configSaves.length === 1);
      await page.evaluate(() => (window as any).__tsTest.setRevision('revision-B'));
      await save.click();
      await page.waitForFunction(() => (window as any).__tsTest.configSaves.length === 2);
      expect(await page.evaluate(() => { const t = (window as any).__tsTest; return { saves: t.saves, drafts: t.staged().length, savedRevision: t.savedRevision(),
        revisions: t.configSaves.map((n: any) => n.tailscaleCredentialIntent.expectedCredentialRevision) }; })).toEqual({
          saves: 0, drafts: 0, savedRevision: 'revision-B', revisions: ['revision-A', 'revision-A'] });
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s offers neither reuse nor clear for an empty credential node', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}?mode=ordinary`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      expect(await page.getByRole('button', { name: '使用已保存密钥', exact: true }).count()).toBe(0);
      await page.goto(`${origin}/${endpoint}?mode=credential-settings-empty`);
      expect(await page.getByRole('button', { name: '清除', exact: true }).count()).toBe(0);
      expect(await page.getByText('未保存', { exact: true }).count()).toBe(1);
    } finally { await page.close(); }
  }, 30_000);

  it('cancel during retained prepare cannot issue a login, and a late prepare cannot revive it', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=retained-prepare`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      await page.getByRole('button', { name: '使用已保存密钥', exact: true }).click();
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releasePrepare);
      await page.getByRole('button', { name: '取消', exact: true }).click();
      await page.getByRole('button', { name: '放弃', exact: true }).click();
      await page.evaluate(() => (window as any).__tsTest.releasePrepare());
      await page.waitForFunction(() => (window as any).__tsTest.cancels.length > 0);
      expect(await page.evaluate(() => { const t = (window as any).__tsTest; return { starts: t.starts, saves: t.saves, refreshes: t.refreshes }; })).toEqual({ starts: 0, saves: 0, refreshes: 0 });
      expect(await page.locator('#mts-authkey').count()).toBe(0);
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s refreshes actual saved activation after an unknown backend result without claiming login', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}?mode=retained-error`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      await page.getByRole('button', { name: '使用已保存密钥', exact: true }).click();
      await page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.refreshes === 1);
      expect(await page.evaluate(() => { const t = (window as any).__tsTest; return { starts: t.starts, saves: t.saves, cancels: t.cancels.length }; })).toEqual({ starts: 1, saves: 0, cancels: 1 });
      expect(await page.getByText('授权已完成', { exact: true }).count()).toBe(0);
      expect(await page.locator(endpoint === '__ts-login' ? '#mts-authkey' : '#ts-authkey').inputValue()).toBe('');
      expect(await page.locator('body').textContent()).not.toContain('synthetic-activated');
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s browser login parks an active credential through the same backend request without pre-save', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}?mode=active-credential`);
      await page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => { const t = (window as any).__tsTest; return { saves: t.saves, logouts: t.logouts,
        mode: t.request.mode, revision: t.request.expectedCredentialRevision, replace: t.request.replaceIdentity,
        authKey: t.candidate.tailscaleSettings.authKey }; })).toEqual({ saves: 0, logouts: 0, mode: 'browser', revision: 'revision-A', replace: false, authKey: undefined });
    } finally { await page.close(); }
  }, 30_000);

  it.each(['browser', 'authkey'])('non-iOS explicit %s switch keeps the original gated logout/save/login flow', async loginMode => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=state-switch`);
      if (loginMode === 'authkey') {
        await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
        await page.locator('#mts-authkey').fill('synthetic-test-key');
      }
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { logouts: t.logouts, replace: t.request.replaceIdentity, mode: t.request.mode };
      })).toEqual({ logouts: 1, replace: true, mode: loginMode });
    } finally { await page.close(); }
  }, 30_000);

  it('Android switches a browser-only node through one backend request, never a renderer logout', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=android-switch`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { logouts: t.logouts, saves: t.saves, replace: t.request.replaceIdentity, mode: t.request.mode,
          revision: t.request.expectedCredentialRevision ?? null, noticed: !!t.topConfirm() };
      })).toEqual({ logouts: 0, saves: 0, replace: true, mode: 'browser', revision: null, noticed: false });
    } finally { await page.close(); }
  }, 30_000);

  it.each(['empty', 'other'])('Android switch skips the notice for a same-run %s set with no STATUS frame', async proof => {
    for (const loginMode of ['browser', 'authkey']) {
      const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
      try {
        await page.goto(origin + '/__ts-login?mode=android-switch-' + proof);
        if (loginMode === 'authkey') {
          await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
          await page.locator('#mts-authkey').fill('synthetic-test-key');
        }
        await page.locator('.m-form-foot .primary').click();
        await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
        expect(await page.evaluate(() => {
          const t = (window as any).__tsTest;
          return { notice: !!t.topConfirm(), starts: t.starts, logouts: t.logouts,
            replace: t.request.replaceIdentity, mode: t.request.mode, mainStops: t.mainStops };
        })).toEqual({ notice: false, starts: 1, logouts: 0, replace: true, mode: loginMode, mainStops: 0 });
      } finally { await page.close(); }
    }
  }, 45_000);

  it.each(['empty', 'other'])('Android retained-key login skips the notice for a same-run %s set', async proof => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(origin + '/__ts-login?mode=android-stop-retained-' + proof);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      await page.getByRole('button', { name: '使用已保存密钥', exact: true }).click();
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { notice: !!t.topConfirm(), reuse: t.request.reuseRetainedAuthKey,
          replace: t.request.replaceIdentity, mainStops: t.mainStops };
      })).toEqual({ notice: false, reuse: true, replace: false, mainStops: 0 });
    } finally { await page.close(); }
  }, 30_000);

  it.each(['stale', 'legacy', 'starting', 'restarted'])('Android %s proof asks and cancellation submits nothing', async proof => {
    for (const retained of [false, true]) {
      const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
      try {
        await page.goto(origin + '/__ts-login?mode=' + (retained ? 'android-stop-retained-' : 'android-switch-') + proof);
        if (retained) {
          await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
          await page.getByRole('button', { name: '使用已保存密钥', exact: true }).click();
        }
        await page.locator('.m-form-foot .primary').click();
        await page.waitForFunction(() => !!(window as any).__tsTest.topConfirm());
        expect(await page.evaluate(() => (window as any).__tsTest.topConfirm().message.startsWith('暂时无法确认'))).toBe(true);
        await page.getByRole('dialog', { name: retained ? '断开连接并登录？' : '断开连接并切换账号？' })
          .getByRole('button', { name: '取消', exact: true }).click();
        expect(await page.evaluate(() => {
          const t = (window as any).__tsTest;
          return { notice: !!t.topConfirm(), starts: t.starts, prepares: t.prepares, logouts: t.logouts };
        })).toEqual({ notice: false, starts: 0, prepares: 0, logouts: 0 });
      } finally { await page.close(); }
    }
  }, 45_000);

  it('Android says the proxy will stay disconnected before a switch stops the proxy holding the node', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=android-switch-held`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.topConfirm());
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { title: t.topConfirm().title, keepsDisconnected: t.topConfirm().message.includes('代理会保持断开'),
          prepares: t.prepares, starts: t.starts, logouts: t.logouts };
      })).toEqual({ title: '断开连接并切换账号？', keepsDisconnected: true, prepares: 0, starts: 0, logouts: 0 });
      await page.evaluate(() => (window as any).__tsTest.topConfirm().onConfirm());
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { logouts: t.logouts, mainStops: t.mainStops, replace: t.request.replaceIdentity };
      })).toEqual({ logouts: 0, mainStops: 0, replace: true });
    } finally { await page.close(); }
  }, 30_000);

  it('Android asks before a switch even when neither status can be read, without claiming a holder', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=android-switch-unknown`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.topConfirm());
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { title: t.topConfirm().title, unsure: t.topConfirm().message.startsWith('暂时无法确认'),
          keepsDisconnected: t.topConfirm().message.includes('代理会保持断开'), starts: t.starts };
      })).toEqual({ title: '断开连接并切换账号？', unsure: true, keepsDisconnected: true, starts: 0 });
      await page.evaluate(() => (window as any).__tsTest.topConfirm().onConfirm());
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
    } finally { await page.close(); }
  }, 30_000);

  it('Android asks before signing in with the stored key stops the proxy holding the node', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=android-stop-retained`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      await page.getByRole('button', { name: '使用已保存密钥', exact: true }).click();
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.topConfirm());
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { title: t.topConfirm().title, keepsDisconnected: t.topConfirm().message.includes('代理会保持断开'),
          prepares: t.prepares, starts: t.starts };
      })).toEqual({ title: '断开连接并登录？', keepsDisconnected: true, prepares: 0, starts: 0 });
      await page.evaluate(() => (window as any).__tsTest.topConfirm().onConfirm());
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { replace: t.request.replaceIdentity, reuse: t.request.reuseRetainedAuthKey, mainStops: t.mainStops };
      })).toEqual({ replace: false, reuse: true, mainStops: 0 });
    } finally { await page.close(); }
  }, 30_000);

  it('desktop offers to stop the proxy that holds the node, then switches and leaves it stopped', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop?mode=desktop-switch-held`);
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.topConfirm());
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { title: t.topConfirm().title, keepsDisconnected: t.topConfirm().message.includes('代理会保持断开'),
          starts: t.starts, logouts: t.logouts, mainStops: t.mainStops };
      })).toEqual({ title: '断开连接并切换账号？', keepsDisconnected: true, starts: 0, logouts: 0, mainStops: 0 });
      await page.evaluate(() => (window as any).__tsTest.topConfirm().onConfirm());
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { logouts: t.logouts, mainStops: t.mainStops, mainStarts: t.mainStarts, replace: t.request.replaceIdentity };
      })).toEqual({ logouts: 1, mainStops: 1, mainStarts: 0, replace: true });
      expect(await page.evaluate(() => (window as any).__tsTest.expectedStops)).toEqual([{
        expectedMainGeneration: 7, expectedSelectedServerId: null, expectedSelectionIntentGeneration: 3,
      }]);
    } finally { await page.close(); }
  }, 30_000);

  it('desktop settings logout asks before stopping the proxy that holds the node, then logs out', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop?mode=credential-settings-logout-held`);
      await page.getByRole('button', { name: '退出登录', exact: true }).click();
      await page.waitForFunction(() => !!(window as any).__tsTest.topConfirm());
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { title: t.topConfirm().title, keepsDisconnected: t.topConfirm().message.includes('代理会保持断开'),
          logouts: t.logouts, mainStops: t.mainStops };
      })).toEqual({ title: '断开连接并退出登录？', keepsDisconnected: true, logouts: 0, mainStops: 0 });
      await page.evaluate(() => (window as any).__tsTest.topConfirm().onConfirm());
      await page.waitForFunction(() => (window as any).__tsTest.logouts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { mainStops: t.mainStops, mainStarts: t.mainStarts };
      })).toEqual({ mainStops: 1, mainStarts: 0 });
      expect(await page.evaluate(() => (window as any).__tsTest.expectedStops)).toEqual([{
        expectedMainGeneration: 7, expectedSelectedServerId: null, expectedSelectionIntentGeneration: 3,
      }]);
    } finally { await page.close(); }
  }, 30_000);

  it('desktop iOS consumer keeps a draft edited during the atomic backend request and refreshes once', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop?mode=ios-replace`);
      await page.locator('#ts-login-control-url').fill('https://candidate.example');
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseStart);
      await page.locator('#ts-login-control-url').fill('https://later-draft.example');
      await page.evaluate(() => (window as any).__tsTest.releaseStart());
      await page.waitForFunction(() => (window as any).__tsTest.refreshes === 1);
      expect(await page.locator('#ts-login-control-url').inputValue()).toBe('https://later-draft.example');
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { saves: t.saves, logouts: t.logouts, starts: t.starts, replace: t.request.replaceIdentity };
      })).toEqual({ saves: 0, logouts: 0, starts: 1, replace: true });
    } finally { await page.close(); }
  }, 30_000);

  it.each(['browser', 'authkey'])('iOS explicit %s switch waits for the backend, displays all phases, and refreshes once before completing', async loginMode => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=ios-replace`);
      if (loginMode === 'authkey') {
        await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
        await page.locator('#mts-authkey').fill('synthetic-test-key');
      }
      await page.locator('#mts-control-url').fill('https://candidate.example');
      await page.locator('.m-form-foot .primary').click();
      await page.getByText('正在断开代理连接…', { exact: true }).waitFor();
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { prepares: t.prepares, saves: t.saves, logouts: t.logouts, starts: t.starts, refreshes: t.refreshes, replace: t.request.replaceIdentity, mode: t.request.mode };
      })).toEqual({ prepares: 1, saves: 0, logouts: 0, starts: 1, refreshes: 0, replace: true, mode: loginMode });
      for (const [phase, copy] of [['retiringIdentity', '正在退出旧账号…'], ['savingCandidate', '正在保存节点配置…'], ['startingConnection', '正在重新连接代理…']]) {
        await page.evaluate(phase => {
          const t = (window as any).__tsTest;
          t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase, url: null });
        }, phase);
        await page.getByRole('status').filter({ hasText: copy }).waitFor();
      }
      await page.evaluate(() => {
        const t = (window as any).__tsTest;
        t.emit('onTailscaleStatus', { serverId: 'ts-1', backendState: 'Running', loggedIn: true, tailscaleIPs: [], peers: [], expired: false });
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, attemptId: 'old-request', phase: 'authorized' });
      });
      expect(await page.getByRole('dialog').count()).toBe(1);
      await page.evaluate(() => {
        const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', mainGeneration: 8, identityEpoch: 'fresh', url: null });
      });
      await page.getByText('主连接中的该节点已授权；这不代表新保存的认证设置已生效。', { exact: true }).waitFor();
      expect(await page.getByRole('dialog').count()).toBe(1);
      await page.evaluate(() => (window as any).__tsTest.releaseStart());
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { refreshes: t.refreshes, cancels: t.cancels.length, mainStarts: t.mainStarts, mainStops: t.mainStops };
      })).toEqual({ refreshes: 1, cancels: 0, mainStarts: 0, mainStops: 0 });
    } finally { await page.close(); }
  }, 30_000);

  it.each([
    ['nativeRetirementUnknown', '无法安全退出旧账号。请重试。'],
    ['profileBindingUnknown', '无法安全退出旧账号。请重试。'],
    ['stateRevisionChanged', '登录状态已变更，请重新尝试。'],
    ['candidateConfigurationChanged', '配置已变化，请重试。'],
  ])('iOS replacement %s refreshes its committed candidate and shows finite localized failure', async (reason, copy) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=ios-replace-error&reason=${reason}`);
      await page.locator('#mts-control-url').fill('https://candidate.example');
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseStart);
      await page.evaluate(() => (window as any).__tsTest.releaseStart());
      await page.getByText(copy, { exact: false }).first().waitFor();
      expect(await page.evaluate(() => (window as any).__tsTest.refreshes)).toBe(1);
      expect(await page.locator('.m-form-foot .primary').isEnabled()).toBe(true);
      expect(await page.locator('body').innerText()).not.toContain(reason);
      expect(await page.getByRole('dialog').count()).toBe(1);
    } finally { await page.close(); }
  }, 30_000);

  it('cancelled iOS replacement still refreshes after invoke settles, while late authorization cannot restore it', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=ios-replace-cancel`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseStart);
      await page.locator('.m-form-head .m-form-x').click();
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__tsTest.refreshes)).toBe(0);
      await page.evaluate(() => {
        const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', mainGeneration: 8, identityEpoch: 'fresh' });
        t.releaseStart();
      });
      await page.waitForFunction(() => (window as any).__tsTest.refreshes === 1);
      expect(await page.evaluate(() => (window as any).__tsTest.attempt().phase)).toBe('cancelled');
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(0);
    } finally { await page.close(); }
  }, 30_000);

  it('iOS saved account actions stay visible and the actual mobile host passes explicit switch intent', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=ios-settings`);
      await page.getByRole('button', { name: '切换账号', exact: true }).click();
      await page.getByRole('dialog').last().locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseStart);
      expect(await page.evaluate(() => (window as any).__tsTest.request.replaceIdentity)).toBe(true);
      expect(await page.evaluate(() => (window as any).__tsTest.logouts)).toBe(0);
    } finally { await page.close(); }
  }, 30_000);

  it('iOS independent logout delegates normal Start/Stop to one backend call', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=ios-settings`);
      await page.getByRole('button', { name: '退出登录', exact: true }).click();
      await page.getByRole('dialog').last().getByRole('button', { name: '退出登录', exact: true }).click();
      await page.waitForFunction(() => (window as any).__tsTest.logouts === 1);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { starts: t.mainStarts, stops: t.mainStops, refreshes: t.refreshes };
      })).toEqual({ starts: 0, stops: 0, refreshes: 1 });
    } finally { await page.close(); }
  }, 30_000);

  it('iOS starts the real login action, shows preparation while invoke waits, and detaches authorized progress without late cancel', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      page.setDefaultTimeout(4000);
      await page.goto(`${origin}/__ts-login?mode=ios-pending`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      await page.locator('#mts-authkey').fill('synthetic-test-key');
      await page.locator('.m-form-foot .primary').click();
      await page.getByText('正在准备代理连接，请完成系统授权。').waitFor();
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { saves: t.saves, starts: t.starts, prepares: t.prepares, logouts: t.logouts };
      })).toEqual({ saves: 1, starts: 1, prepares: 1, logouts: 0 });
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { ...test.startRequest, phase: 'waitingForReady' });
      });
      await page.getByText('等待代理就绪…').waitFor();
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { ...test.startRequest, phase: 'authorized', mainGeneration: 7, identityEpoch: 'epoch-A', url: null });
      });
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__tsTest.releaseStart());
      await page.waitForTimeout(50);
      expect(await page.evaluate(() => {
        const t = (window as any).__tsTest;
        return { cancels: t.cancels.length, mainStarts: t.mainStarts, mainStops: t.mainStops };
      })).toEqual({ cancels: 0, mainStarts: 0, mainStops: 0 });
    } finally { await page.close(); }
  }, 30_000);

  it('iOS existing identity returns a specific retirement hint without blind logout', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=ios-existing`);
      await page.getByRole('button', { name: 'Auth Key', exact: true }).click();
      await page.locator('#mts-authkey').fill('synthetic-test-key');
      await page.locator('.m-form-foot .primary').click();
      await page.getByText('更换账号前需要安全退出旧账号。请使用“切换账号”。', { exact: false }).first().waitFor();
      expect(await page.evaluate(() => (window as any).__tsTest.logouts)).toBe(0);
      expect(await page.locator('.m-form-foot .primary').isEnabled()).toBe(true);
    } finally { await page.close(); }
  }, 30_000);

  it('URL arrived → close revokes attempt before native cleanup; late AUTH and progress cannot reopen', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.attempt()?.phase === 'starting');
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { serverId: 'ts-1', attemptId: test.attempt().attemptId,
          phase: 'awaitingAuth', url: 'https://login.example/auth' });
      });
      await page.getByText('https://login.example/auth').waitFor();
      expect(await page.evaluate(() => (window as any).__tsTest.opens)).toEqual(['https://login.example/auth']);
      const attemptId = await page.evaluate(() => (window as any).__tsTest.attempt().attemptId as string);
      await page.locator('.m-form-head .m-form-x').click();
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await page.evaluate(id => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { serverId: 'ts-1', attemptId: id,
          phase: 'awaitingAuth', url: 'https://login.example/late' });
        test.emit('onTailscaleAuth', { serverId: 'ts-1', nodeName: 'n', url: 'https://login.example/late' });
      }, attemptId);
      expect(await page.evaluate(() => (window as any).__tsTest.opens)).toEqual(['https://login.example/auth']);
      expect(await page.evaluate(() => (window as any).__tsTest.attempt().phase)).toBe('cancelled');
      expect(await page.evaluate(() => (window as any).__tsTest.cancels.length)).toBeGreaterThan(0);
    } finally { await page.close(); }
  }, 30_000);

  it.each([
    ['__ts-login', '.m-form-head .m-form-x'],
    ['__ts-desktop', '.entry-form-dlg .dlg-foot .btn.ghost'],
  ].flatMap(([endpoint, close]) => ['add', 'existing', 'add-authorized', 'add-racing', 'add-retry', 'add-corrected',
    'add-retry-prepare', 'add-retry-prepare-registered', 'add-retry-prepare-authorized']
    .map(mode => ({ endpoint, close, mode }))))
  ('$endpoint $mode gives native Cancel exact Add ownership', async ({ endpoint, close, mode }) => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    page.setDefaultTimeout(7_000);
    try {
      await page.goto(`${origin}/${endpoint}?mode=${mode}`);
      await page.locator('.m-form-foot .primary, .entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      if (mode === 'add' || mode === 'add-racing') {
        await page.evaluate(() => {
          const t = (window as any).__tsTest;
          t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'awaitingAuth', url: 'https://login.example/auth' });
        });
        await page.waitForFunction(() => {
          const t = (window as any).__tsTest;
          return t.attempt(t.startRequest.serverId)?.phase === 'awaitingAuth';
        });
      }
      if (mode === 'add-authorized') {
        // Authorized after an edit keeps it open; a later attempt resets the phase to starting.
        await page.locator('#mts-name, #ts-login-name').fill('Edited');
        await page.evaluate(() => { const t = (window as any).__tsTest; t.authorizedNatively = true; t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', url: null }); });
        await page.locator('.m-form-foot .primary, .entry-form-dlg .btn.flow').click();
        await page.waitForFunction(() => (window as any).__tsTest.starts === 2);
      }
      const retryPrepareHeld = mode.startsWith('add-retry-prepare');
      if (mode === 'add-retry' || mode === 'add-corrected' || retryPrepareHeld) {
        await page.evaluate(mode => {
          const t = (window as any).__tsTest;
          t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'failed', reason: 'processExited', url: null });
          if (mode.startsWith('add-retry-prepare')) {
            t.holdPrepare = mode.endsWith('-registered') ? 'registered' : 'beforeDispatch';
            t.authorizedNatively = mode.endsWith('-authorized');
          }
        }, mode);
        if (mode === 'add-corrected') {
          await page.locator('#mts-name, #ts-login-name').fill('Corrected');
          await page.locator('#mts-control-url, #ts-login-control-url').fill('https://headscale.example');
        }
        await page.locator('.m-form-foot .primary, .entry-form-dlg .btn.flow').click({ timeout: 6_000 });
        await page.waitForFunction(count => {
          const t = (window as any).__tsTest;
          return count === 1 ? t.prepares === 2 && typeof t.releasePrepare === 'function' : t.starts === count;
        }, retryPrepareHeld ? 1 : 2, { timeout: 6_000 });
      }
      await page.locator(close).click();
      await page.evaluate(() => (window as any).__tsTest.topConfirm()?.onConfirm());
      await page.waitForFunction(() => (window as any).__tsTest.cancels.length > 0);
      if (retryPrepareHeld) {
        await page.waitForFunction(() => (window as any).__tsTest.discards.length === 2);
        await page.evaluate(() => (window as any).__tsTest.releasePrepare());
        await page.waitForFunction(() => {
          const t = (window as any).__tsTest;
          const retryId = t.discards[0][1];
          return t.cancels.filter(([, id]: [string, string]) => id === retryId).length === 2;
        });
      }
      if (mode === 'add-racing') {
        await page.waitForFunction(() => typeof (window as any).__tsTest.releaseCancel === 'function');
        await page.evaluate(() => {
          const t = (window as any).__tsTest;
          t.authorizedNatively = true;
          t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', url: null });
          t.releaseCancel();
        });
      }
      const result = await page.evaluate(() => {
        const t = (window as any).__tsTest;
        const progress = t.attempt(t.startRequest.serverId);
        return { deletes: t.deletes, discards: t.discards, request: t.startRequest, form: t.provisionalForm,
          prepared: t.preparedForms.at(-1), correctedAttemptId: t.correctedAttemptId, present: t.candidatePresent(),
          phase: progress?.phase, latestAttemptId: progress?.attemptId, starts: t.starts, saves: t.saves };
      });
      expect(result.deletes).toEqual([]);
      const started = [result.request.serverId, result.request.attemptId];
      if (retryPrepareHeld) {
        expect(result.latestAttemptId).not.toBe(result.request.attemptId);
        expect(result.discards).toEqual([[result.request.serverId, result.latestAttemptId], started]);
        expect([result.starts, result.saves]).toEqual([1, 1]);
        expect(result.present).toBe(mode.endsWith('-authorized'));
      } else {
        expect(result.discards).toEqual(mode === 'existing' ? [] : [started]);
        expect(result.present).toBe(!['add', 'add-retry', 'add-corrected'].includes(mode));
      }
      if (mode !== 'existing') {
        expect(result.form.formId).toBeTruthy();
        expect(result.form.formId).toBe(result.prepared.formId);
        expect(result.form.serverId).toBe(result.request.serverId);
      }
      if (mode === 'add-retry') expect(result.form.attemptId).not.toBe(result.prepared.attemptId);
      if (mode === 'add-corrected') expect(result.correctedAttemptId).toBe(result.prepared.attemptId);
      if (mode === 'add-racing') expect(result.phase).toBe('cancelled');
    } finally { await page.close(); }
  }, 30_000);

  it('closing while prepare is pending prevents save/start and still cancels the registered attempt', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=prepare`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.prepares === 1);
      await page.locator('.m-form-head .m-form-x').click();
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__tsTest.releasePrepare());
      await page.waitForFunction(() => (window as any).__tsTest.cancels.length >= 2);
      expect(await page.evaluate(() => (window as any).__tsTest.starts)).toBe(0);
      expect(await page.evaluate(() => (window as any).__tsTest.saves)).toBe(0);
      expect(await page.evaluate(() => (window as any).__tsTest.attempt().phase)).toBe('cancelled');
    } finally { await page.close(); }
  }, 30_000);

  it('old panel A cannot render or clear newer attempt B on the same server', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.attempt()?.phase === 'starting');
      const oldId = await page.evaluate(() => (window as any).__tsTest.attempt().attemptId as string);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.begin('attempt-b');
        test.emit('onTailscaleLoginProgress', { serverId: 'ts-1', attemptId: 'attempt-b',
          phase: 'awaitingAuth', url: 'https://login.example/owned-by-b' });
      });
      expect(await page.getByText('https://login.example/owned-by-b').count()).toBe(0);
      await page.locator('.m-form-head .m-form-x').click();
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__tsTest.authUrl())).toBe('https://login.example/owned-by-b');
      expect(await page.evaluate(() => (window as any).__tsTest.attempt())).toMatchObject({ attemptId: 'attempt-b', phase: 'awaitingAuth' });
      expect(await page.evaluate(() => (window as any).__tsTest.initiated())).toBe(true);
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toContainEqual(['ts-1', oldId]);
    } finally { await page.close(); }
  }, 30_000);

  it('confirmed authorization closes its own panel without cancelling or keeping the submitted notice', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { serverId: 'ts-1', attemptId: test.attempt().attemptId,
          phase: 'authorized', url: null });
      });
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await page.locator('.m-toast').filter({ hasText: '授权已完成' }).waitFor();
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
      expect(await page.evaluate(() => (window as any).__tsTest.initiated())).not.toBe(true);
      expect(await page.evaluate(() => (window as any).__tsTest.authUrl())).toBeFalsy();
    } finally { await page.close(); }
  }, 30_000);

  it('authorization may arrive before the start receipt; its late receipt does not revive the panel', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=early-start`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseStart);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { serverId: 'ts-1', attemptId: test.attempt().attemptId,
          phase: 'authorized', url: null });
      });
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__tsTest.releaseStart());
      await page.waitForTimeout(50);
      expect(await page.getByRole('dialog').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('returning from the browser reconciles an authorized receipt when its event was missed', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipt = { serverId: 'ts-1', attemptId: test.attempt().attemptId, phase: 'authorized' };
        window.dispatchEvent(new Event('focus'));
      });
      await page.getByRole('dialog').waitFor({ state: 'detached', timeout: 1500 });
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it.each(['__ts-login', '__ts-desktop'])('%s preserves a pushed URL when an older receipt arrives', async endpoint => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/${endpoint}`);
      await page.locator(endpoint === '__ts-login' ? '.m-form-foot .primary' : '.dlg-foot .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.holdProgress = true;
        test.receipt = { ...test.attempt(), phase: 'starting' };
        window.dispatchEvent(new Event('focus'));
      });
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseProgress);
      const url = 'https://login.example/fresh-url';
      expect(await page.evaluate(async url => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { ...test.receipt, phase: 'awaitingAuth', url });
        test.holdProgress = false;
        test.releaseProgress();
        await new Promise(requestAnimationFrame);
        return { phase: test.attempt().phase, receiptUrl: test.attempt().url, cachedUrl: test.authUrl() };
      }, url)).toEqual({ phase: 'awaitingAuth', receiptUrl: url, cachedUrl: url });

      const newUrl = 'https://login.example/later-url';
      await page.evaluate(url => {
        const test = (window as any).__tsTest;
        test.receipt = { ...test.receipt, phase: 'awaitingAuth', url };
        window.dispatchEvent(new Event('focus'));
      }, newUrl);
      await page.waitForFunction(url => {
        const test = (window as any).__tsTest;
        return test.attempt().url === url && test.authUrl() === url;
      }, newUrl);

      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipt = { ...test.receipt, phase: 'authorized', url: null };
        window.dispatchEvent(new Event('focus'));
      });
      await page.waitForFunction(() => (window as any).__tsTest.attempt().phase === 'authorized');
      expect(await page.evaluate(() => (window as any).__tsTest.authUrl())).toBeFalsy();
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('a failed receipt read reports unknown status and a later read clears it without changing authorization', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').waitFor();
      await page.evaluate(() => { (window as any).__tsTest.failProgress = true; });
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      const message = page.getByText(zhCN.ts.loginProgressReadFailed, { exact: true });
      await message.waitFor();
      expect(await page.evaluate(() => (window as any).__tsTest.attempt().phase)).toBe('starting');
      await page.evaluate(() => {
        (window as any).__tsTest.failProgress = false;
        window.dispatchEvent(new Event('focus'));
      });
      await message.waitFor({ state: 'detached' });
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { serverId: 'ts-1', attemptId: test.attempt().attemptId,
          phase: 'authorized' });
      });
      await page.getByRole('dialog').waitFor({ state: 'detached' });
    } finally { await page.close(); }
  }, 30_000);

  it('an unknown old session stays visible and Auth Key submission fails closed when the re-read fails', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=state-read-fail`);
      await page.getByRole('button', { name: 'Auth Key' }).click();
      await page.getByText('旧登录状态暂无法确认；提交 Auth Key 前会重新读取，读取失败则不会更换账号。').waitFor();
      await page.locator('#mts-authkey').fill('synthetic-test-key');
      await page.locator('.m-form-foot .primary').click();
      await page.locator('.m-form-notice.err').waitFor();
      expect(await page.locator('.m-form-notice.err').textContent()).toMatch(
        /无法读取旧登录会话|无法核对已有授权状态/,
      );
      expect(await page.evaluate(() => (window as any).__tsTest.starts)).toBe(0);
      expect(await page.getByRole('dialog').count()).toBe(1);
    } finally { await page.close(); }
  }, 30_000);

  it('a confirmed old session shows the account replacement warning', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=state-true`);
      await page.getByRole('button', { name: 'Auth Key' }).click();
      await page.getByText('提交将退出当前登录并使用新 Auth Key。').waitFor();
      expect(await page.getByText('旧登录状态暂无法确认；提交 Auth Key 前会重新读取，读取失败则不会更换账号。').count()).toBe(0);
    } finally { await page.close(); }
  }, 30_000);

  it.each([
    ['invalidAuthUrl', '控制面返回了无效登录地址，请检查控制面配置。'],
    ['configurationPending', '配置已变化，请重试。'],
  ])('shows a missed native %s on return without closing the saved login form', async (reason, copy) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      await page.evaluate(reason => {
        const test = (window as any).__tsTest;
        test.receipt = { serverId: 'ts-1', attemptId: test.attempt().attemptId,
          phase: 'failed', reason };
        window.dispatchEvent(new Event('focus'));
      }, reason);
      await page.waitForFunction(() => (window as any).__tsTest.attempt().phase === 'failed');
      expect(await page.getByRole('dialog').count()).toBe(1);
      await page.getByText(`节点已保存；本次授权尚未完成。 ${copy}`).waitFor();
      expect(await page.getByText(reason).count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('an old authorized receipt cannot complete a newer request', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipt = { serverId: 'ts-1', attemptId: test.attempt().attemptId, phase: 'authorized' };
        test.begin('attempt-b');
        window.dispatchEvent(new Event('focus'));
      });
      await page.waitForTimeout(100);
      expect(await page.getByRole('dialog').count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__tsTest.attempt())).toMatchObject({ attemptId: 'attempt-b', phase: 'starting' });
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('a receipt arriving after the panel was cancelled cannot restore authorization', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login`);
      await page.locator('.m-form-foot .primary').waitFor();
      await page.evaluate(() => { (window as any).__tsTest.holdProgress = true; });
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseProgress);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipt = { serverId: 'ts-1', attemptId: test.attempt().attemptId, phase: 'authorized' };
      });
      await page.locator('.m-form-head .m-form-x').click();
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__tsTest.releaseProgress());
      await page.waitForTimeout(50);
      expect(await page.evaluate(() => (window as any).__tsTest.attempt().phase)).toBe('cancelled');
      expect(await page.evaluate(() => (window as any).__tsTest.cancels.length)).toBeGreaterThan(0);
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(0);
    } finally { await page.close(); }
  }, 30_000);

  it('edits made while save is in flight remain visible after authorization', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=delayed-save`);
      await page.locator('#mts-control-url').fill('https://first.example');
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseSave);
      await page.locator('#mts-control-url').fill('https://second.example');
      await page.evaluate(() => (window as any).__tsTest.releaseSave());
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleLoginProgress', { serverId: 'ts-1', attemptId: test.attempt().attemptId,
          phase: 'authorized', url: null });
      });
      await page.getByText('授权已完成').waitFor();
      expect(await page.getByRole('dialog').count()).toBe(1);
      expect(await page.locator('#mts-control-url').inputValue()).toBe('https://second.example');
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('global main-core Running cannot complete the request; a bound receipt does', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-login?mode=main`);
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__tsTest.attempt()?.phase === 'mainCore');
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.emit('onTailscaleStatus', { serverId: 'ts-1', backendState: 'Running', loggedIn: true,
          expired: false, peers: [], tailscaleIPs: [], authURL: 'https://login.example/unbound' });
        test.emit('onTailscaleAuth', { serverId: 'ts-1', nodeName: 'n', url: 'https://login.example/unbound' });
      });
      await page.waitForTimeout(50);
      expect(await page.getByRole('dialog').count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__tsTest.opens)).toEqual([]);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipt = { ...test.startRequest, phase: 'mainCore', mainGeneration: 7, identityEpoch: 'epoch-A', url: 'https://login.example/bound' };
        window.dispatchEvent(new Event('focus'));
      });
      await page.getByText('https://login.example/bound', { exact: true }).waitFor();
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipt = { ...test.receipt, phase: 'authorized', url: null };
        window.dispatchEvent(new Event('focus'));
      });
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);
  it('desktop closes only after the exact local terminal receipt, with one success and no cancel', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop`);
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      // started and a browser URL are handoff/pending facts, not native completion.
      await page.evaluate(() => {
        const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'awaitingAuth', url: 'https://login.example/auth' });
      });
      await page.locator('#ts-auth-url').waitFor();
      expect(await page.locator('.entry-form-dlg').count()).toBe(1);
      expect(await page.getByText('在浏览器完成授权后请返回 Polaris。本机确认完成后会自动关闭此窗口；提前关闭会取消尚未完成的授权。').count()).toBe(1);
      await page.evaluate(() => window.dispatchEvent(new Event('focus')));
      await page.waitForFunction(() => (window as any).__tsTest.progressQueries.length > 0);
      expect(await page.locator('.entry-form-dlg').count()).toBe(1);
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(0);
      await page.evaluate(() => {
        const t = (window as any).__tsTest;
        const terminal = { ...t.startRequest, phase: 'authorized', url: null };
        t.emit('onTailscaleLoginProgress', terminal);
        t.emit('onTailscaleLoginProgress', terminal);
      });
      await page.locator('.entry-form-dlg').waitFor({ state: 'detached' });
      await page.locator('.m-toast').filter({ hasText: '授权已完成' }).waitFor();
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(1);
      expect(await page.evaluate(() => { const t = (window as any).__tsTest;
        return { cancels: t.cancels, stops: t.mainStops, logouts: t.logouts, active: t.initiated() === true, url: t.authUrl() ?? null }; })).toEqual({
        cancels: [], stops: 0, logouts: 0, active: false, url: null,
      });
    } finally { await page.close(); }
  }, 30_000);

  it('desktop early authorization detaches before a late start response can send cancel', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop?mode=early-start`);
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseStart);
      await page.evaluate(() => { const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', url: null }); });
      await page.locator('.entry-form-dlg').waitFor({ state: 'detached' });
      await page.evaluate(async () => { (window as any).__tsTest.releaseStart();
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))); });
      expect(await page.locator('.entry-form-dlg').count()).toBe(0);
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('desktop main observation requires its bound authorized receipt and never stops the main core', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop?mode=main`);
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.attempt()?.phase === 'mainCore');
      await page.evaluate(() => { const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', mainGeneration: 8, identityEpoch: 'epoch-A' });
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', mainGeneration: 7, identityEpoch: 'other-epoch' });
        window.dispatchEvent(new Event('focus')); });
      await page.waitForFunction(() => (window as any).__tsTest.progressQueries.length > 0);
      expect(await page.locator('.entry-form-dlg').count()).toBe(1);
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(0);
      // Event missed while the official browser was foreground: read the native
      // request receipt on focus, not the aggregate logged-in status.
      await page.evaluate(() => { const t = (window as any).__tsTest;
        t.receipt = { ...t.startRequest, phase: 'authorized', mainGeneration: 7, identityEpoch: 'epoch-A', url: null };
        window.dispatchEvent(new Event('focus')); });
      await page.locator('.entry-form-dlg').waitFor({ state: 'detached' });
      expect(await page.evaluate(() => { const t = (window as any).__tsTest;
        return { cancels: t.cancels, stops: t.mainStops, starts: t.mainStarts }; })).toEqual({ cancels: [], stops: 0, starts: 0 });
    } finally { await page.close(); }
  }, 30_000);

  it('desktop failure remains retryable and a stale authorized attempt cannot complete its successor', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop`);
      const submit = page.locator('.entry-form-dlg .btn.flow');
      await submit.click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      const old = await page.evaluate(() => (window as any).__tsTest.startRequest);
      await page.evaluate(() => { const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'failed', reason: 'nativeRetirementUnknown', url: null }); });
      await page.locator('.entry-form-dlg .dlg-err').waitFor();
      expect(await page.locator('.entry-form-dlg').count()).toBe(1);
      expect(await submit.isEnabled()).toBe(true);
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(0);
      await submit.click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 2);
      await page.evaluate(old => { const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...old, phase: 'authorized', url: null }); }, old);
      expect(await page.locator('.entry-form-dlg').count()).toBe(1);
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(0);
      await page.evaluate(() => { const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', url: null }); });
      await page.locator('.entry-form-dlg').waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it.each(['cancel', 'leave'])('desktop %s revokes the pending request; late completion cannot close a new dialog', async action => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop`);
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      const old = await page.evaluate(() => (window as any).__tsTest.startRequest);
      if (action === 'cancel') await page.getByRole('button', { name: '取消', exact: true }).click();
      else await page.evaluate(() => (window as any).__tsTest.closeForms());
      await page.locator('.entry-form-dlg').waitFor({ state: 'detached' });
      await page.waitForFunction(() => (window as any).__tsTest.cancels.length === 1);
      await page.evaluate(old => { const t = (window as any).__tsTest;
        t.reopen(); t.emit('onTailscaleLoginProgress', { ...old, phase: 'authorized', url: null }); }, old);
      await page.locator('.entry-form-dlg').waitFor();
      expect(await page.evaluate(() => (window as any).__tsTest.attempt().phase)).toBe('cancelled');
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(0);
    } finally { await page.close(); }
  }, 30_000);

  it('desktop closes the completed instance while preserving another open dialog', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop`);
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      const first = await page.evaluate(() => (window as any).__tsTest.forms()[0].instanceId);
      const second = await page.evaluate(() => (window as any).__tsTest.reopen());
      expect(second).not.toBe(first);
      await page.evaluate(() => { const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', url: null }); });
      await page.waitForFunction(second => (window as any).__tsTest.forms().length === 1
        && (window as any).__tsTest.forms()[0].instanceId === second, second);
      expect(await page.locator('.entry-form-dlg').count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('desktop preserves a newer draft after authorization and detaches before later unmount', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__ts-desktop`);
      await page.locator('.entry-form-dlg .btn.flow').click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      await page.locator('#ts-login-control-url').fill('https://later-draft.example');
      await page.evaluate(() => { const t = (window as any).__tsTest;
        t.emit('onTailscaleLoginProgress', { ...t.startRequest, phase: 'authorized', url: null }); });
      await page.waitForFunction(() => document.querySelector<HTMLInputElement>('#ts-login-control-url')?.value === 'https://later-draft.example'
        && document.querySelector<HTMLButtonElement>('.entry-form-dlg .btn.flow')?.disabled === false);
      expect(await page.locator('.entry-form-dlg').count()).toBe(1);
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(1);
      await page.evaluate(() => (window as any).__tsTest.closeForms());
      await page.locator('.entry-form-dlg').waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__tsTest.cancels)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it('desktop same-node retry recovers B on focus and rejects a delayed A receipt', async () => {
    const page = await browser.newPage({ viewport: { width: 1100, height: 850 }, locale: 'zh-CN' });
    try {
      page.setDefaultTimeout(4000);
      await page.goto(`${origin}/__ts-desktop`);
      const submit = page.locator('.entry-form-dlg .btn.flow');
      await submit.click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 1);
      const attemptA = await page.evaluate(() => (window as any).__tsTest.attempt().attemptId as string);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.holdProgress = true;
        test.receipts[test.attempt().attemptId] = { ...test.attempt(), phase: 'awaitingAuth', url: 'https://login.example/old-A' };
        window.dispatchEvent(new Event('focus'));
      });
      await page.waitForFunction(() => !!(window as any).__tsTest.releaseProgress);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.holdProgress = false;
        test.emit('onTailscaleLoginProgress', { ...test.attempt(), phase: 'failed', reason: 'authorizationTimedOut', url: null });
      });
      await page.waitForFunction(() => document.querySelector<HTMLButtonElement>('.entry-form-dlg .btn.flow')?.disabled === false);
      await submit.click();
      await page.waitForFunction(() => (window as any).__tsTest.starts === 2);
      const attemptB = await page.evaluate(() => (window as any).__tsTest.attempt().attemptId as string);
      expect(attemptB).not.toBe(attemptA);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipts[test.attempt().attemptId] = { ...test.attempt(), phase: 'mainCore', mainGeneration: 7, identityEpoch: 'epoch-B', url: 'https://login.example/bound-B' };
        window.dispatchEvent(new Event('focus'));
      });
      const url = page.locator('.entry-form-dlg input[readonly]');
      await page.waitForFunction(() => document.querySelector<HTMLInputElement>('.entry-form-dlg input[readonly]')?.value === 'https://login.example/bound-B');
      await page.evaluate(() => (window as any).__tsTest.releaseProgress());
      await page.waitForTimeout(50);
      expect(await url.inputValue()).toBe('https://login.example/bound-B');
      expect(await page.evaluate(() => (window as any).__tsTest.progressQueries.at(-1))).toEqual(['ts-1', attemptB]);
      await page.evaluate(() => {
        const test = (window as any).__tsTest;
        test.receipts[test.attempt().attemptId] = { ...test.receipts[test.attempt().attemptId], phase: 'authorized', url: null };
        window.dispatchEvent(new Event('focus'));
      });
      await page.waitForFunction(() => (window as any).__tsTest.attempt().phase === 'authorized');
      await page.locator('.entry-form-dlg').waitFor({ state: 'detached' });
      expect(await page.locator('.m-toast').filter({ hasText: '授权已完成' }).count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__tsTest.attempt().attemptId)).toBe(attemptB);
      expect(await page.evaluate(() => (window as any).__tsTest.mainStops)).toBe(0);
    } finally { await page.close(); }
  }, 30_000);
});
