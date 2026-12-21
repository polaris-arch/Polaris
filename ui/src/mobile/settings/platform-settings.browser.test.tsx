import path from 'node:path';
import { chromium, type Browser, type Locator, type Page } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React, { useMemo, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { GeneralPage } from '/src/mobile/settings/GeneralPage';
import { DisplayPage } from '/src/mobile/settings/DisplayPage';
import { BackupPage } from '/src/mobile/settings/BackupPage';
import { AboutPage } from '/src/mobile/settings/AboutPage';
import { UpdatePage } from '/src/mobile/settings/UpdatePage';
import AppUpdateCard from '/src/components/screens/settings/AppUpdateCard';
import { MobileSettingsScreen } from '/src/mobile/settings/MobileSettingsScreen';
import { MobileShell } from '/src/mobile/MobileShell';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { dismissTop } from '/src/mobile/back-stack';
import { installAndroidFoldLayout, installIosLayout } from '/src/mobile/ios-layout';
import { AppAddPanel } from '/src/mobile/forms/AppAddPanel';
import { MobileRulesScreen } from '/src/mobile/screens/rules/RulesScreen';
import NetworkProfilesScreen from '/src/components/screens/rules/NetworkProfilePanel';
import { DialogHost } from '/src/components/dialogs/DialogHost';
import { useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { useAppPresetsStore } from '/src/store/use-app-presets-store';
import { configBaseVersion } from '/src/lib/staged-config';
import { createCommit, WriteErrorsContext } from '/src/mobile/settings/write-feedback';
import { runAppUpdateCheck } from '/src/mobile/settings/app-update-check';
import { api, autoStartApi, privacyApi, systemApi, updateApi, versionApi } from '/src/ipc/api-client';
import { DEMO_CONFIG } from '/harness-fixture';
import i18n, { i18nReady, syncLanguageChoice } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/redesign.css';
await i18nReady; await i18n.changeLanguage('en-US');
const query = new URLSearchParams(location.search);
if (query.get('page') === 'apps' || query.get('page') === 'app-add') {
  await import('/src/mobile/forms/forms.css');
}
if (query.get('page') === 'apps') {
  if (query.has('dnsFixture')) await import('/src/mobile/screens/rules/rules-screen.css');
  await import('/src/mobile/screens/rules/rules-redesign.css');
}
const duoDetail = query.get('page') === 'duo-detail';
const startsOnRules = query.get('page') === 'apps' || query.has('dnsFixture');
const FormHost = duoDetail || startsOnRules ? (await import('/src/mobile/forms/MobileFormHost')).MobileFormHost : null;
document.documentElement.dataset.mobileOs = query.get('os') ?? 'ios';
if (duoDetail && document.documentElement.dataset.mobileOs === 'ios') {
  document.documentElement.dataset.iosLayoutSource = 'uikit-viewport';
  installIosLayout();
}
if (duoDetail && document.documentElement.dataset.mobileOs === 'android') installAndroidFoldLayout();
const control = window.__platformSettings = { bootReads: 0, bootWrites: [], backupReads: 0,
  passwordReads: [], skipCalls: [], writes: [], boot: true, installedReads: 0, saves: [],
  updateChecks: 0, updateProgressReads: 0, iosSourceReads: 0, openedUpdateDestinations: [],
  orientation: false, orientationReads: 0, orientationWrites: [], changeLanguage: syncLanguageChoice, dismissTop };
control.resume = () => {
  window.dispatchEvent(new Event('blur'));
  Object.defineProperty(document, 'hidden', { configurable: true, value: true });
  document.dispatchEvent(new Event('visibilitychange'));
  delete document.hidden;
  document.dispatchEvent(new Event('visibilitychange'));
  window.dispatchEvent(new Event('focus'));
};
const readWifiChoices = async names => {
  control.wifiChoiceReads++;
  if (control.holdWifiRead) {
    control.holdWifiRead = false;
    await new Promise(resolve => { control.releaseWifiRead = resolve; });
  }
  return names;
};
if (query.has('vpnSettingsBridge')) {
  control.vpnSettingsRequests = [];
  window.polarisVpnSettings = {
    onmessage: null,
    postMessage(message) {
      control.vpnSettingsRequests.push(message);
      this.onmessage?.({ data: control.vpnSettingsReply ?? 'ok' });
    },
  };
}
api.app.screenOrientation = enabled => {
  if (enabled === undefined) {
    control.orientationReads++;
    return Promise.resolve(control.orientation);
  }
  return new Promise((resolve, reject) => {
    control.orientationWrites.push({
      enabled, resolve() { control.orientation = enabled; resolve(enabled); }, reject
    });
  });
};
autoStartApi.getStatus = async () => { control.bootReads++; return control.boot; };
autoStartApi.set = async enabled => { control.bootWrites.push(enabled); control.boot = enabled; };
api.systemBackup.getStatus = async () => { control.backupReads++; return false; };
api.systemBackup.set = async value => { control.systemBackupSetting = value; };
if (query.has('backupSwitches')) {
  api.backup.importPick = async () => ({
    canceled: false, filePath: '/tmp/fixture.polaris-backup', previewDigest: 'fixture-preview-digest',
    available: ['manualNodes', 'meshRouting'], blockedCategories: ['meshRouting'],
  });
}

privacyApi.hasPassword = () => new Promise((resolve, reject) => control.passwordReads.push({ resolve, reject }));
privacyApi.setPassword = async () => ({ success: true });
const updateListeners = new Set();
updateApi.onProgress = listener => {
  updateListeners.add(listener);
  return () => updateListeners.delete(listener);
};
control.updateListenerCount = () => updateListeners.size;
control.emitUpdateProgress = frame => {
  for (const listener of updateListeners) listener(frame);
};
updateApi.getProgress = async () => { control.updateProgressReads++; return null; };
updateApi.check = async () => { control.updateChecks++; return { hasUpdate: false }; };
updateApi.iosSource = async () => {
  control.iosSourceReads++;
  const source = query.get('updateSource') ?? 'unknown';
  if (source === 'unavailable') throw new Error('No native response');
  return { source, appStoreId: query.get('storeId') ?? undefined };
};
if (query.has('updateSource') || query.has('aboutLinks')) systemApi.openExternal = async url => {
  control.openedUpdateDestinations.push(url);
  if (query.has('aboutLinks') && url.endsWith('/NOTICE')) throw new Error('Fixture rejected external URL');
};
updateApi.skip = version => new Promise((resolve, reject) => control.skipCalls.push({ version, resolve, reject }));
versionApi.getInfo = async () => ({ appVersion: '1.0.0', coreVersion: '1.15.0', platform: document.documentElement.dataset.mobileOs });
const initial = { autoPrivacyMode: true, autoConnect: true, autoStart: false, autoCheckUpdate: query.has('updateSource'),
  servers: [], subscriptions: [], trafficRules: [], dnsRules: [], customAppPresets: [],
  ...(query.has('dnsFixture') ? {
    dnsServers: DEMO_CONFIG.dnsServers, dnsServerGroups: DEMO_CONFIG.dnsServerGroups,
  } : {}),
  ...(query.has('listFixture') ? {
    defaultFakeIpFilterList: ['captive.apple.com', 'ntp.org', 'time.android.com'],
    ...(query.has('listRace') ? { fakeIpFilterList: [] } : {}),
    bypassLAN: true, bypassLANList: ['192.0.2.0/24'], tunConfig: { inboundExcludeCidrs: [] },
  } : {}),
  appRules: [{ appId: 'youtube', action: 'direct', enabled: true }] };
if (query.has('wifiFixture')) {
  initial.networkProfiles = [{ id: 'office', name: 'Office', enabled: true, match: { ssids: [' Office Wi-Fi '] } }];
  control.wifiRequests = 0;
  control.wifiChoiceReads = 0;
  api.networkProfile.wifiChoices = () => readWifiChoices(control.wifiChoices ?? {
    connected: ['  Current  '], saved: ['  Current  ', ' current ', 'و'.repeat(16)],
  });
  control.stageWifiName = () => {
    useStagedConfigStore.setState({ enabled: true });
    useStagedConfigStore.getState().stage({
      id: 'setting:networkProfiles', kind: 'setting', label: 'Edit Wi-Fi name', entityPath: ['networkProfiles'],
      nextValue: [{ ...initial.networkProfiles[0], match: { ssids: ['New Office Wi-Fi'] } }],
    });
  };
  let wifiGranted = false;
  control.sourceReads = 0;
  api.networkProfile.resolvedSources = async () => (control.sourceReads++, [{
    profileId: 'office', available: true, reason: null, matched: true, wifiPermissionGranted: wifiGranted,
  }]);
  api.networkProfile.requestWifiPermission = async () => {
    wifiGranted = ++control.wifiRequests === 2;
    return { granted: wifiGranted };
  };
  control.wifiSettings = 0;
  api.networkProfile.openWifiLocationSettings = async () => {
    if (++control.wifiSettings === 1) throw new Error('Android Settings is unavailable');
  };
}
if (query.has('firstWifiProfile')) {
  control.wifiGranted = false;
  control.wifiRequests = [];
  control.wifiChoiceReads = 0;
  control.wifiSettings = 0;
  api.networkProfile.requestWifiPermission = async checkOnly => {
    control.wifiRequests.push(checkOnly);
    if (!checkOnly && control.allowWifiRequest) control.wifiGranted = true;
    return { granted: control.wifiGranted };
  };
  api.networkProfile.wifiChoices = () => readWifiChoices(control.wifiChoices ?? {
    connected: [], saved: [], ...(control.wifiGranted ? {} : { connectedIssue: 'accessDenied' }),
  });
  api.networkProfile.openWifiLocationSettings = async () => {
    if (++control.wifiSettings === 1) throw new Error('Android Settings is unavailable');
  };
}
if (query.get('page') === 'desktop-wifi') {
  document.documentElement.dataset.os = query.get('os') ?? 'mac';
  await import('/src/styles/index.css');
  useAppStore.setState({ privacyMode: false });
  control.macPermission = 'notDetermined';
  control.macReads = [];
  control.macSettings = 0;
  control.wifiChoiceReads = 0;
  api.networkProfile.requestWifiPermission = async checkOnly => {
    control.macReads.push(checkOnly);
    if (!checkOnly) control.macPermission = 'denied';
    if (control.macPermission === 'ipcError') throw new Error('Location status read failed');
    const state = control.macPermission;
    if (control.holdMacRead) {
      control.holdMacRead = false;
      await new Promise(resolve => { control.releaseMacRead = resolve; });
    }
    return { state };
  };
  api.networkProfile.openWifiLocationSettings = async () => {
    control.macSettings++;
    if (control.macSettings === 1) throw new Error('System Settings is unavailable');
  };
  api.networkProfile.wifiChoices = () => readWifiChoices(control.wifiChoices ?? {
    connected: control.macNetwork ? [control.macNetwork] : [], saved: [],
  });
}
let saved = initial;
let configChanged;
if (query.has('listRace')) {
  control.replies = [];
  control.readsAfterRejection = 0;
  control.publish = () => configChanged?.();
  control.disk = () => saved;
  control.external = entries => { saved = {...saved, fakeIpFilterList: entries}; control.publish(); };
}
api.config.get = async () => {
  if (control.initialRejected) control.readsAfterRejection++;
  if (control.holdRead) {
    control.holdRead = false;
    await new Promise(resolve => { control.releaseRead = resolve; });
  }
  return saved;
};
api.config.save = async (candidate, deferRestart, baseVersion, autoApply, hotOnly) => {
  if (baseVersion !== configBaseVersion(saved)) return { status: 'conflict' };
  if (!deferRestart || !autoApply || !hotOnly) throw new Error('Fixture requires native hot admission');
  control.saves.push(candidate);
  if (control.replies) {
    const status = await new Promise(resolve => control.replies.push(resolve));
    if (status !== 'saved') {
      control.initialRejected = control.replies.length === 1;
      return { status };
    }
  }
  saved = candidate;
  if (!control.replies) configChanged?.();
  return { status: 'saved', config: saved, version: configBaseVersion(saved), savedOffline: true };
};
api.config.onChangedReady = async listener => {
  if (query.has('listFixture')) configChanged = listener;
  return () => { configChanged = undefined; };
};
api.config.meshRouteReport = async () => null;
api.system.listInstalledApps = async () => { control.installedReads++; return [{ packageName: 'fixture.app', label: 'Fixture app', system: false }]; };
api.ruleResources.getCatalog = async () => ({ items: [
  { name: 'youtube', category: 'geosite' },
  ...(query.has('appAddValidation') ? [{ name: 'fixture-private', category: 'geoip' }] : []),
] });
api.ruleResources.list = async () => [{ id: 'youtube-resource', name: 'geosite-youtube' }];
api.ruleResources.onProgress = () => () => {};
if (query.get('page') === 'app-add') {
  control.galleryReads = 0;
  control.iconWrites = [];
  api.ruleResources.fetchIconGalleries = async () => {
    control.galleryReads++;
    return [{ name: 'Fixture logo', url: 'https://example.test/logo.png' }];
  };
  api.icon.cacheAppIcon = async (id, url) => {
    control.iconWrites.push({ id, url });
    return 'polaris-icon://c/' + id + '.png';
  };
}
useAppStore.setState({ config: initial, servers: [], subscriptions: [] });
useStagedConfigStore.getState().hydrate(initial);
// Built-in labelKey is a suffix; appPresetLabel supplies the rules.apps. prefix.
useAppPresetsStore.setState({ loaded: true, loading: false, failed: false,
  presets: [{ id: 'youtube', labelKey: 'youtube', emoji: '▶', category: 'video',
    geositeTags: ['youtube'], geoipTags: [], processNames: [] }] });
if (query.get('page') === 'apps') control.inspectApps = () => {
  const { loaded, loading, failed, presets } = useAppPresetsStore.getState();
  return { language: i18n.language, loaded, loading, failed, presets,
    appRules: useAppStore.getState().config?.appRules };
};
await runAppUpdateCheck(async () => ({ hasUpdate: true, updateInfo: { version: '9.8.7' } }), initial);
function App() {
  const [config, setConfig] = useState(initial);
  const [errors, setErrors] = useState({});
  const [destination, setDestination] = useState(startsOnRules ? 'rules' : 'settings');
  const commit = useMemo(() => createCommit(setErrors, i18n.t.bind(i18n)), []);
  const update = async patch => { control.writes.push(patch); setConfig(previous => ({ ...previous, ...patch })); };
  const mode = query.get('page');
  return <WriteErrorsContext.Provider value={errors}>{FormHost
    ? <><MobileShell active={destination} onSelect={setDestination} toastHost={query.has('listRace') ? <MobileToaster /> : undefined}>
        {destination === 'rules' ? <MobileRulesScreen /> : <MobileSettingsScreen />}
      </MobileShell><FormHost /></>
    : mode === 'desktop-wifi' ? <><NetworkProfilesScreen /><DialogHost /></>
    : mode === 'desktop-update' ? <AppUpdateCard config={config} update={update} />
    : mode === 'root' ? <MobileSettingsScreen />
    : mode === 'app-add' ? <AppAddPanel instanceId="fixture-app" />
    : mode === 'backup'
    ? <BackupPage commit={commit} /> : mode === 'about' ? <AboutPage commit={commit} /> : mode === 'update'
    ? <UpdatePage config={config} update={update} commit={commit} />
    : mode === 'display' ? <DisplayPage config={config} update={update} commit={commit} />
    : <GeneralPage config={config} update={update} commit={commit} />}</WriteErrorsContext.Provider>;
}
createRoot(document.getElementById('root')).render(<App />);
`;

let server: ViteDevServer;
let browser: Browser;
let origin: string;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile platform settings and void skip receipts', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'platform-settings-fixture',
      resolveId(id) { if (id === '/platform-settings-fixture.tsx') return id; },
      load(id) { if (id === '/platform-settings-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__platform-settings', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__platform-settings',
          '<html lang="en-US"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/platform-settings-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (!address || typeof address !== 'object') throw new Error('Vite did not bind');
    origin = 'http://127.0.0.1:' + address.port;
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  async function fixture(query: string): Promise<Page> {
    const page = await browser.newPage();
    await page.goto(origin + '/__platform-settings?' + query);
    await page.locator('[data-setting], [data-push], .m-form-layer, .mr-screen').first().waitFor();
    return page;
  }

  it('uses the actual safe content width for Android continuous portrait Settings', async () => {
    const page = await browser.newPage({ viewport: { width: 700, height: 920 } });
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail');
      const layout = page.locator('.ms-layout');
      const categories = page.locator('.ms-categories');
      const detail = page.locator('.ms-detail');
      const split = () => layout.getAttribute('data-split');
      await expect.poll(split).toBe('true');
      await categories.locator('[data-push="network"]').click();
      const selected = categories.locator('[data-push="network"][aria-current="page"]');
      expect(await selected.evaluate(row => row.clientWidth)).toBe(await categories.locator('.ms-card').evaluate(card => card.clientWidth));
      expect(await selected.evaluate(row => parseFloat(getComputedStyle(row).borderRadius))).toBeGreaterThan(0);
      expect((await categories.boundingBox())!.x).toBe(12);
      expect((await detail.boundingBox())!.x).toBe(205);
      expect(await detail.evaluate(el => getComputedStyle(el).overflowY)).toBe('auto');
      expect((await layout.boundingBox())!.width).toBe(676);
      const openDetail = await detail.elementHandle();

      await page.setViewportSize({ width: 695, height: 920 });
      await expect.poll(split).toBe('false');
      expect(await categories.isVisible()).toBe(false);
      expect(await detail.evaluate((el, previous) => el === previous, openDetail)).toBe(true);

      await page.setViewportSize({ width: 700, height: 920 });
      await expect.poll(split).toBe('true');
      await page.evaluate(() => document.documentElement.style.setProperty('--safe-r', '8px'));
      await expect.poll(split).toBe('false');
      await page.evaluate(() => document.documentElement.style.removeProperty('--safe-r'));
      await expect.poll(split).toBe('true');
      expect(await detail.evaluate((el, previous) => el === previous, openDetail)).toBe(true);

      await page.setViewportSize({ width: 390, height: 760 });
      await expect.poll(split).toBe('false');
      const back = page.getByRole('button', { name: 'Back', exact: true });
      await back.waitFor();
      await page.keyboard.press('Escape');
      expect(await detail.isVisible()).toBe(true);
      await back.press('Enter');
      await categories.waitFor();
      const network = categories.locator('[data-push="network"]');
      await expect.poll(() => network.evaluate(el => el === document.activeElement)).toBe(true);
      await network.click();
      await back.waitFor();
      expect(await page.evaluate('window.__platformSettings.dismissTop()')).toBe(true);
      await expect.poll(() => network.evaluate(el => el === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  });

  it('keeps Android book Settings panes out of the hinge and the edge opposite the rail', async () => {
    const width = 920, height = 680;
    const page = await browser.newPage({ viewport: { width, height } });
    page.setDefaultTimeout(4000);
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail');
      await page.locator('.ms-categories').waitFor();
      await page.evaluate(({ width, height }) => {
        const root = document.documentElement;
        root.style.setProperty('--safe-l', '16px');
        root.style.setProperty('--safe-r', '28px');
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width, height, left: 16, right: 28, verticalBarSide: 'unspecified',
          reservedRegions: [{ kind: 'division', orientation: 'vertical', x: 452, y: 0, width: 16, height }],
        } };
        window.dispatchEvent(new Event('polaris-android-viewport-change'));
      }, { width, height });
      const split = page.locator('.ms-layout[data-split="true"]');
      await split.waitFor();
      await split.locator('[data-push="display"]').click();
      await expect.poll(() => page.locator('.m-page').evaluate(el => {
        const css = getComputedStyle(el);
        return [css.paddingLeft, css.paddingRight];
      })).toEqual(['12px', '40px']);
      const categories = (await split.locator('.ms-categories').boundingBox())!;
      const detail = (await split.locator('.ms-detail').boundingBox())!;
      expect(categories.x + categories.width).toBeLessThanOrEqual(452);
      expect(detail.x).toBeGreaterThanOrEqual(468);
      expect(detail.x + detail.width).toBeLessThanOrEqual(width - 28);
      expect(await split.locator('.ms-detail').evaluate(el => getComputedStyle(el).overflowY)).toBe('auto');
    } finally { await page.close(); }
  });

  it('preserves the Android book detail scroll when canceling an inline backup preview', async () => {
    const width = 920, height = 680;
    const page = await browser.newPage({ viewport: { width, height }, hasTouch: true });
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail&backupSwitches');
      await page.locator('.ms-categories').waitFor();
      await page.evaluate(({ width, height }) => {
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width, height, verticalBarSide: 'unspecified',
          reservedRegions: [{ kind: 'division', orientation: 'vertical', x: 460, y: 0, width: 0, height }],
        } };
        window.dispatchEvent(new Event('polaris-android-viewport-change'));
      }, { width, height });
      const detail = page.locator('.ms-layout[data-split="true"] .ms-detail');
      await page.locator('.ms-categories [data-push="backup"]').click();
      await detail.locator('[data-setting="backup-actions"]').getByRole('button', { name: /import/i }).tap();
      const preview = detail.locator('[data-setting="backup-import-file"]');
      await preview.waitFor();
      const bounds = (await detail.boundingBox())!;
      await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
      await page.mouse.wheel(0, 950);
      await expect.poll(() => detail.evaluate(el => el.scrollTop === el.scrollHeight - el.clientHeight)).toBe(true);
      await detail.locator('[data-setting="backup-import-actions"]').getByRole('button', { name: 'Cancel', exact: true }).tap();
      await preview.waitFor({ state: 'hidden' });
      await page.evaluate(async () => {
        window.dispatchEvent(new Event('polaris-fold-layout-change'));
        for (let frame = 0; frame < 3; frame++) await new Promise(requestAnimationFrame);
      });
      const [offset, max] = await detail.evaluate(el => [el.scrollTop, el.scrollHeight - el.clientHeight]);
      expect(max).toBeGreaterThan(0);
      expect(offset).toBe(max);
    } finally { await page.close(); }
  });

  it.each(['android', 'ios'] as const)('keeps the %s landscape rail on the physical portrait-bottom edge', async (os) => {
    const page = await browser.newPage({ viewport: { width: 667, height: 390 } });
    try {
      await page.goto(origin + '/__platform-settings?os=' + os + '&page=duo-detail');
      const nav = page.locator('.m-nav');
      const rotate = async (sequence: number, side: 'left' | 'right' | undefined, systemSide?: 'left' | 'right') => {
        await page.evaluate(({ os, sequence, side, systemSide }) => {
          const root = document.documentElement;
          root.dataset.iosVerticalSizeClass = 'compact';
          root.dataset.iosVerticalBarSide = systemSide ?? 'unspecified';
          // Equal left/right insets and identical window bounds remove geometry as a clue.
          const value = { width: 667, height: 390, portraitBottomSide: side,
            verticalBarSide: systemSide ?? 'unspecified' as const, reservedRegions: [] };
          if (os === 'ios') window.__polarisIosViewport = { sequence, value };
          else window.__polarisAndroidViewport = { sequence, value };
          window.dispatchEvent(new Event('polaris-' + os + '-viewport-change'));
        }, { os, sequence, side, systemSide });
        await page.waitForFunction(edge => document.documentElement.dataset.mobileNavigationRail === edge, systemSide ?? side);
      };
      await rotate(1, 'right');
      expect((await nav.boundingBox())!.x).toBeGreaterThan(570);
      await rotate(2, 'left');
      expect((await nav.boundingBox())!.x).toBeLessThan(30);
      await page.locator('html').evaluate(root => { root.setAttribute('dir', 'rtl'); });
      await rotate(3, 'right');
      expect((await nav.boundingBox())!.x).toBeGreaterThan(570);
      if (os === 'ios') {
        await rotate(4, 'right', 'left');
        expect((await nav.boundingBox())!.x).toBeLessThan(30);
      }
    } finally { await page.close(); }
  });

  it('keeps separate UIKit-guided content gutters for outer and split portrait panes', async () => {
    const page = await browser.newPage({ viewport: { width: 466, height: 678 } });
    try {
      await page.goto(origin + '/__platform-settings?os=ios&page=duo-detail');
      const pane = page.locator('.m-screen-viewport');
      const settings = pane.locator('.ms-layout');
      await settings.waitFor();
      let sequence = 0;
      for (const [width, height, side, left, right] of [
        [466, 678, 'right', 16, 8],
        [520, 626, 'right', 12, 8],
        [520, 626, 'left', 8, 12],
        [466, 678, 'right', 16, 8],
      ] as const) {
        await page.setViewportSize({ width, height });
        await page.evaluate(({ width, height, side, sequence }) => {
          const x = side === 'left' ? 0 : width - 56;
          document.documentElement.dataset.iosVerticalBarSide = side;
          window.__polarisIosViewport = { sequence, value: {
            width, height, top: 18, bottom: 12, verticalBarSide: side,
            windowAspectRatio: width / height, reservedRegions: [],
            horizontalSizeClass: 'compact', verticalSizeClass: 'regular',
            verticalBarLayout: { frame: { x, y: 8, width: 56, height: height - 16 },
              statusBar: { x, y: 8, width: 56, height: 28 } },
          } };
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        }, { width, height, side, sequence: ++sequence });
        await expect.poll(() => pane.evaluate((el, side) => {
          const pane = el.getBoundingClientRect();
          const inner = el.querySelector('.ms-layout')?.getBoundingClientRect();
          return [document.documentElement.dataset.iosNativeBar !== undefined,
            document.documentElement.dataset.mobileNavigationRail === side,
            pane.width, inner && inner.left - pane.left, inner && pane.right - inner.right];
        }, side)).toEqual([true, true, width - 56, left, right]);
      }
    } finally { await page.close(); }
  });

  it('keeps the opposing safe edge of a wide UIKit side rail', async () => {
    const page = await browser.newPage({ viewport: { width: 960, height: 620 } });
    try {
      await page.goto(origin + '/__platform-settings?os=ios&page=duo-detail');
      const pane = page.locator('.m-screen-viewport');
      await pane.locator('.ms-layout').waitFor();
      for (const [side, sequence, left, right] of [
        ['left', 1, 8, 40],
        ['right', 2, 28, 8],
      ] as const) {
        await page.evaluate(({ side, sequence }) => {
          const root = document.documentElement;
          root.style.setProperty('--safe-l', '16px');
          root.style.setProperty('--safe-r', '28px');
          root.dataset.iosVerticalBarSide = side;
          const x = side === 'left' ? 0 : 904;
          window.__polarisIosViewport = { sequence, value: {
            width: 960, height: 620, top: 18, bottom: 12, verticalBarSide: side,
            windowAspectRatio: 960 / 620, reservedRegions: [],
            horizontalSizeClass: 'regular', verticalSizeClass: 'regular',
            verticalBarLayout: { frame: { x, y: 8, width: 56, height: 604 },
              statusBar: { x, y: 8, width: 56, height: 28 } },
          } };
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        }, { side, sequence });
        await expect.poll(() => pane.evaluate(el => {
          const outer = el.getBoundingClientRect();
          const inner = el.querySelector('.ms-layout')?.getBoundingClientRect();
          return [document.documentElement.dataset.mobileNavigationRail,
            outer.width, inner && inner.left - outer.left, inner && outer.right - inner.right];
        })).toEqual([side, 904, left, right]);
      }
    } finally { await page.close(); }
  });

  it.each([['ltr', 'right'], ['rtl', 'left']] as const)(
    'keeps iOS book content on its own side of the %s hinge with a %s rail', async (dir, side) => {
      const width = 750, height = 620;
      const page = await browser.newPage({ viewport: { width, height } });
      try {
        await page.goto(origin + '/__platform-settings?os=ios&page=duo-detail');
        const settings = page.locator('.ms-layout');
        await settings.waitFor();
        const publish = async (hinge: number, guide = true) => {
          await page.evaluate(({ width, height, dir, side, hinge, guide }) => {
            const root = document.documentElement;
            root.dir = dir;
            root.dataset.iosVerticalBarSide = side;
            root.style.setProperty('--safe-l', '16px');
            root.style.setProperty('--safe-r', '28px');
            window.__polarisIosViewport = { sequence: (window.__polarisIosViewport?.sequence ?? 0) + 1, value: {
              width, height, left: 16, right: 28, verticalBarSide: side,
              horizontalSizeClass: 'regular', verticalSizeClass: 'regular',
              reservedRegions: [{ kind: 'division', orientation: 'vertical', x: hinge, y: 0, width: 20, height }],
              verticalBarLayout: { frame: { x: side === 'left' ? 0 : width - 56, y: 8, width: 56, height: guide ? height - 16 : 0 } },
            } };
            window.dispatchEvent(new Event('polaris-ios-viewport-change'));
          }, { width, height, dir, side, hinge, guide });
          await expect.poll(() => page.locator('html').evaluate(root => [
            root.dataset.foldPosture, root.dataset.mobileNavigationRail, root.hasAttribute('data-ios-native-bar'),
          ])).toEqual(['book', side, guide]);
        };
        const pane = page.locator('.m-page');
        await publish(332);
        await expect.poll(() => settings.getAttribute('data-split')).toBe('true');
        await settings.locator('[data-push="display"]').click();
        const splitGeometry = () => settings.evaluate(el => {
          const page = el.parentElement!;
          const { left, right } = page.getBoundingClientRect();
          const { paddingLeft, paddingRight } = getComputedStyle(page);
          const columns = Array.from(el.querySelectorAll(':scope > section')).map(pane => pane.getBoundingClientRect())
            .sort((a, b) => a.left - b.left);
          return [columns[0].left - left, columns[0].right, columns[1].left, right - columns[1].right,
            parseFloat(paddingLeft), parseFloat(paddingRight)];
        });
        const [left, right] = side === 'left' ? [8, 40] : [28, 8];
        await expect.poll(splitGeometry).toEqual([left, 320, 364, right, left, right]);

        await publish(332, false);
        await expect.poll(() => settings.getAttribute('data-split')).toBe(side === 'left' ? 'true' : 'false');
        if (side === 'left') await expect.poll(splitGeometry).toEqual([left, 320, 364, right, left, right]);
        else {
          const detail = (await settings.locator('.ms-detail').boundingBox())!;
          expect(detail.x + detail.width <= 332 || detail.x >= 352).toBe(true);
        }

        await publish(side === 'left' ? 260 : 430);
        await page.getByRole('button', { name: 'Routing', exact: true }).click();
        const chosen = side === 'left' ? 'right' : 'left';
        await expect.poll(() => pane.getAttribute('data-book-pane')).toBe(chosen);
        await expect.poll(() => pane.evaluate((el, chosen) => {
          const css = getComputedStyle(el);
          const padding = parseFloat(chosen === 'left' ? css.paddingRight : css.paddingLeft);
          return padding - parseFloat(css.getPropertyValue('--page-inset'));
        }, chosen)).toBe(0);
      } finally { await page.close(); }
    },
  );

  it('keeps every Android rail destination reachable when a landscape window shrinks', async () => {
    const page = await browser.newPage({ viewport: { width: 667, height: 390 } });
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail');
      const nav = page.locator('.m-nav');
      const tabs = nav.locator('.m-nav-tabs');
      const items = tabs.getByRole('button');
      await tabs.waitFor();
      await expect.poll(() => items.count()).toBe(5);
      for (const [height, minHeight] of [[390, 44], [240, 32], [390, 44]]) {
        await page.setViewportSize({ width: 667, height });
        await expect.poll(() => items.evaluateAll((elements, minHeight) => elements.length === 5 && elements.every(el => {
          const rect = el.getBoundingClientRect(), win = el.ownerDocument.defaultView!;
          return rect.height >= minHeight && rect.width >= 44 && rect.top >= 0 && rect.bottom <= win.innerHeight &&
            [0.2, 0.5, 0.8].every(part =>
              el.contains(el.ownerDocument.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height * part)));
        }), minHeight)).toBe(true);
        expect(await tabs.evaluate(el => el.scrollTop)).toBe(0);
      }
    } finally { await page.close(); }
  });

  it('starts a compact Settings detail at the top after scrolling its categories', async () => {
    const page = await browser.newPage({ viewport: { width: 667, height: 375 } });
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail');
      const scroll = page.locator('.m-scroll');
      const backup = page.locator('.ms-categories [data-push="backup"]');
      await backup.scrollIntoViewIfNeeded();
      expect(await page.locator('.ms-layout').getAttribute('data-split')).toBe('false');
      const catalogueTop = await scroll.evaluate(el => el.scrollTop);
      expect(catalogueTop).toBeGreaterThan(0);
      const nav = page.locator('.m-nav');
      const before = await nav.boundingBox();
      await backup.click();
      await page.locator('.ms-detail .ms-card').first().waitFor();
      expect(await scroll.evaluate(el => el.scrollTop)).toBe(0);

      const back = page.locator('.floating-action-dock [data-back=settings]');
      expect(await nav.boundingBox()).toEqual(before);
      expect(await nav.getByRole('button').count()).toBe(5);
      expect(await nav.getByRole('button', { name: 'Settings', exact: true }).getAttribute('aria-current')).toBe('page');
      expect(await page.locator('.ms-detail [data-back="settings"]').isVisible()).toBe(false);
      await back.click();
      await backup.waitFor();
      expect(await scroll.evaluate(el => el.scrollTop)).toBe(catalogueTop);
      expect(await backup.evaluate(el => document.activeElement === el)).toBe(true);
    } finally { await page.close(); }
  });

  it('collapses configured lists and keeps the editor mounted through resize and first save', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(4000);
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail&listFixture');
      await page.locator('[data-push="dns"]').click();
      const fakeIp = page.locator('[data-setting="fakeip-filter-list-editor"]');
      const toggle = fakeIp.locator('.ms-list-toggle');
      expect(await toggle.getAttribute('aria-expanded')).toBe('false');
      expect(await toggle.locator('.ms-list-count').textContent()).toMatch(/3/);
      expect(await fakeIp.getByRole('textbox').count()).toBe(0);
      await toggle.click();
      await fakeIp.getByRole('button', { name: 'Bulk Import' }).click();
      const draft = fakeIp.locator('textarea');
      await draft.fill('draft.example.invalid');
      await toggle.click();
      expect(await draft.isVisible()).toBe(false);
      await page.setViewportSize({ width: 1100, height: 740 });
      await toggle.click();
      expect(await draft.inputValue()).toBe('draft.example.invalid');
      await fakeIp.getByRole('button', { name: 'Cancel' }).click();

      const saves = () => page.evaluate(() => (window as any).__platformSettings.saves);
      await fakeIp.getByRole('button', { name: 'Add Domain' }).click();
      const addedDomain = fakeIp.getByRole('textbox').last();
      await addedDomain.pressSequentially('new.example.invalid');
      await addedDomain.dispatchEvent('keydown', { key: 'Enter', isComposing: true });
      expect(await addedDomain.evaluate(input => input === document.activeElement)).toBe(true);
      expect(await saves()).toHaveLength(0);
      expect(await toggle.locator('.ms-list-count').textContent()).toMatch(/3/);
      await addedDomain.press('Enter');
      await page.waitForFunction(() => (window as any).__platformSettings.saves.length === 1);
      expect((await saves())[0].fakeIpFilterList).toHaveLength(4);
      await addedDomain.fill('discard.example.invalid');
      await fakeIp.getByRole('button', { name: 'Delete' }).last().click();
      await toggle.locator('.ms-list-count').filter({ hasText: /^3\b/ }).waitFor();
      expect((await saves()).map((save: any) => save.fakeIpFilterList.length)).toEqual([4, 3]);

      await page.locator('[data-push="tun"]').click();
      const bypass = page.locator('[data-setting="tun-bypass-lan-list"]');
      expect(await bypass.locator('.ms-list-toggle').getAttribute('aria-expanded')).toBe('false');
      await bypass.locator('.ms-list-toggle').click();
      await bypass.getByRole('button', { name: 'Add Subnet' }).click();
      await bypass.getByRole('textbox').last().fill('   ');
      await bypass.getByRole('textbox').last().press('Tab');
      expect(await saves()).toHaveLength(2);

      const inbound = page.locator('[data-setting="tun-inbound-exclude"]');
      const emptyEditor = await inbound.locator('[data-list-editor]').elementHandle();
      expect(await inbound.locator('.ms-list-toggle').count()).toBe(0);
      expect(await inbound.getByRole('button', { name: 'Add Subnet' }).isVisible()).toBe(true);
      await inbound.getByRole('button', { name: 'Bulk Import' }).click();
      await inbound.locator('textarea').fill('198.51.100.0/24');
      await inbound.getByRole('button', { name: 'Confirm' }).click();
      await inbound.locator('.ms-list-toggle[aria-expanded="true"]').waitFor();
      expect(await emptyEditor.evaluate(editor => editor.isConnected)).toBe(true);
      expect(await inbound.getByRole('textbox').inputValue()).toBe('198.51.100.0/24');
      expect(await inbound.locator('.ms-list-count').textContent()).toMatch(/^1\b/);
      expect((await saves())[2].tunConfig.inboundExcludeCidrs).toEqual(['198.51.100.0/24']);
    } finally { await page.close(); }
  }, 15_000);

  it.each(['in-flight', 'before publication', 'after rejection'])('keeps the mobile FakeIP deletion %s', async (timing) => {
    const page = await fixture('os=android&page=duo-detail&listFixture&listRace');
    page.setDefaultTimeout(3000);
    try {
      await page.locator('[data-push="dns"]').click();
      const editor = page.locator('[data-setting="fakeip-filter-list-editor"]');
      await editor.getByRole('button', { name: 'Add Domain' }).click();
      const row = editor.getByRole('textbox');
      await row.fill('new.example.invalid');
      await row.press('Enter');
      await page.waitForFunction(() => (window as any).__platformSettings.replies.length === 1);
      if (timing === 'before publication') {
        await page.evaluate(() => { const t = (window as any).__platformSettings; t.holdRead = true; t.replies[0]('saved'); });
        await page.waitForFunction(() => !!(window as any).__platformSettings.releaseRead);
      }
      await editor.getByRole('button', { name: 'Delete' }).click();
      expect(await row.count()).toBe(0);
      if (timing === 'after rejection') {
        await page.evaluate(() => (window as any).__platformSettings.replies[0]('rejected'));
        await page.waitForFunction(() => (window as any).__platformSettings.readsAfterRejection === 1);
        await page.evaluate(() => (window as any).__platformSettings.external(['external.example.invalid']));
        await row.waitFor();
        expect(await row.inputValue()).toBe('external.example.invalid');
        expect(await page.evaluate(() => (window as any).__platformSettings.replies.length)).toBe(1);
        return;
      }
      if (timing === 'in-flight') await page.evaluate(() => (window as any).__platformSettings.replies[0]('saved'));
      await page.waitForFunction(() => (window as any).__platformSettings.replies.length === 2);
      await page.evaluate(() => { const t = (window as any).__platformSettings; t.publish(); t.releaseRead?.(); });
      await editor.locator('.ms-list-count').filter({ hasText: /^1\b/ }).waitFor();
      expect(await row.count()).toBe(0);
      await page.evaluate(() => (window as any).__platformSettings.replies[1]('saved'));
      await page.waitForFunction(() => (window as any).__platformSettings.disk().fakeIpFilterList.length === 0);
      await page.evaluate(() => (window as any).__platformSettings.publish());
      expect(await page.evaluate(() => (window as any).__platformSettings.saves.map((save: any) => save.fakeIpFilterList)))
        .toEqual([['new.example.invalid'], []]);
      expect(await row.count()).toBe(0);
    } finally { await page.close(); }
  }, 15_000);

  it('reports a failed deletion and retries that exact mobile list edit from its toast', async () => {
    const page = await fixture('os=android&page=duo-detail&listFixture&listRace');
    page.setDefaultTimeout(3000);
    try {
      await page.locator('[data-push="dns"]').click();
      const editor = page.locator('[data-setting="fakeip-filter-list-editor"]');
      await editor.getByRole('button', { name: 'Add Domain' }).click();
      const row = editor.getByRole('textbox');
      await row.fill('new.example.invalid');
      await row.press('Enter');
      await page.waitForFunction(() => (window as any).__platformSettings.replies.length === 1);
      await page.evaluate(() => (window as any).__platformSettings.replies[0]('saved'));
      await page.evaluate(() => (window as any).__platformSettings.publish());
      await editor.locator('.ms-list-count').filter({ hasText: /^1\b/ }).waitFor();
      await editor.getByRole('button', { name: 'Delete' }).click();
      await page.waitForFunction(() => (window as any).__platformSettings.replies.length === 2);
      await page.evaluate(() => (window as any).__platformSettings.replies[1]('rejected'));
      const error = editor.locator('[data-write-error]');
      await error.waitFor();
      expect(await page.evaluate(() => (window as any).__platformSettings.disk().fakeIpFilterList)).toEqual(['new.example.invalid']);
      await page.getByRole('button', { name: 'Retry', exact: true }).click();
      await page.waitForFunction(() => (window as any).__platformSettings.replies.length === 3);
      await page.evaluate(() => (window as any).__platformSettings.replies[2]('saved'));
      await page.evaluate(() => (window as any).__platformSettings.publish());
      await error.waitFor({ state: 'hidden' });
      expect(await page.evaluate(() => (window as any).__platformSettings.disk().fakeIpFilterList)).toEqual([]);
      expect(await row.count()).toBe(0);
    } finally { await page.close(); }
  }, 15_000);

  it('reuses the compact page inset only while the Android portrait window is split', async () => {
    const width = 390;
    const height = 700;
    const page = await browser.newPage({ viewport: { width, height } });
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail');
      await page.locator('[data-push="display"]').click();
      const content = page.locator('.ms-detail .ms-card').first();
      await content.waitFor();
      const setMode = (sequence: number, multiWindow: boolean) => page.evaluate(({ sequence, multiWindow, width, height }) => {
        window.__polarisAndroidViewport = { sequence, value: {
          width, height, multiWindow, windowAspectRatio: width / height, verticalBarSide: 'unspecified', reservedRegions: [],
        } };
        window.dispatchEvent(new Event('polaris-android-viewport-change'));
      }, { sequence, multiWindow, width, height });
      expect((await content.boundingBox())!.x).toBe(16);
      await setMode(1, true);
      await page.waitForFunction(() => document.documentElement.hasAttribute('data-android-multi-window'));
      expect((await content.boundingBox())!.x).toBe(12);
      await setMode(2, false);
      await page.waitForFunction(() => !document.documentElement.hasAttribute('data-android-multi-window'));
      expect((await content.boundingBox())!.x).toBe(16);
    } finally { await page.close(); }
  });

  it.each([
    { os: 'ios', width: 440, height: 956, split: false },
    { os: 'ios', width: 812, height: 412, split: true },
    { os: 'android', width: 923, height: 411, split: true },
  ])('sizes the title-less Settings panes on $os at $width px', async ({ os, width, height, split }) => {
    const page = await browser.newPage({ viewport: { width, height } });
    try {
      await page.goto(origin + '/__platform-settings?os=' + os + '&page=duo-detail');
      if (os === 'android') {
        await page.evaluate(({ width, height }) => {
          const root = document.documentElement;
          root.style.setProperty('--safe-t', '24px');
          root.style.setProperty('--safe-l', '66px');
          root.style.setProperty('--safe-b', '24px');
          window.__polarisAndroidViewport = { sequence: 1, value: {
            width, height, windowAspectRatio: width / height, verticalBarSide: 'unspecified', reservedRegions: [],
          } };
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
        }, { width, height });
        await page.waitForFunction(() => document.documentElement.dataset.mobileNavigationRail === 'right');
      }
      const categories = page.locator('.ms-categories');
      const detail = page.locator('.ms-detail');
      const expectNoHeaderGap = async (section: Locator) => {
        const card = section.locator('.ms-card').first();
        await card.waitFor();
        const header = section.locator(':scope > header');
        expect(await header.count()).toBe(1);
        expect(await header.evaluate(el => el.getBoundingClientRect().height)).toBeLessThanOrEqual(1);
        const start = await section.evaluate(el => el.getBoundingClientRect().y + parseFloat(getComputedStyle(el).paddingTop));
        expect((await card.boundingBox())!.y).toBeCloseTo(start, 1);
      };
      await expectNoHeaderGap(categories);
      const catalogBorders = await categories.locator('.ms-card > .ms-category-heading, .ms-card > [data-push]').evaluateAll(rows =>
        rows.map(row => {
          const style = getComputedStyle(row);
          return [row.getAttribute('data-push') ?? 'heading', style.borderTopWidth, style.borderBottomWidth];
        }),
      );
      expect(catalogBorders).toEqual([
        ...(os === 'android' ? [['app-update-available', '0px', '0px']] : []),
        ['heading', '0px', '1px'], ['general', '0px', '0px'], ['display', '0px', '0px'],
        ['heading', '0px', '1px'], ['network', '0px', '0px'], ['dns', '0px', '0px'], ['tun', '0px', '0px'],
        ['heading', '0px', '1px'], ['update', '0px', '0px'], ['backup', '0px', '0px'], ['about', '0px', '0px'],
      ]);
      await categories.locator('[data-push="general"]').click();
      await expectNoHeaderGap(detail);
      const alwaysOnVpn = detail.locator('[data-setting="boot-auto-connect"]');
      expect(await alwaysOnVpn.locator('[aria-haspopup="dialog"]').count()).toBe(os === 'android' ? 1 : 0);
      expect(await page.locator('.ms-layout').getAttribute('data-split')).toBe(String(split));
      if (split) {
        const layout = await page.locator('.ms-layout').boundingBox();
        expect((await categories.boundingBox())!.width).toBeCloseTo(layout!.width / 6, 0);
        const selected = categories.locator('[data-push="general"][aria-current="page"]');
        const card = (await selected.locator('..').boundingBox())!;
        const row = (await selected.boundingBox())!;
        const heading = (await categories.locator('.ms-category-heading').first().boundingBox())!;
        expect([heading.x, heading.width, heading.y + heading.height]).toEqual([row.x, row.width, row.y]);
        expect(row.x).toBeCloseTo(card.x + 1, 0);
        expect(row.width).toBeCloseTo(card.width - 2, 0);
        expect(await selected.evaluate(el => getComputedStyle(el).paddingInlineStart)).toBe('10px');
        const next = (await categories.locator('[data-push="display"]').boundingBox())!;
        expect(next.y).toBeCloseTo(row.y + row.height, 1);
        const bottom = await page.locator('.m-scroll').evaluate(el => el.getBoundingClientRect().bottom);
        for (const section of [categories, detail]) {
          const pane = await section.evaluate(el => {
            el.scrollTo({ top: el.scrollHeight, behavior: 'instant' });
            return { bottom: el.getBoundingClientRect().bottom, tail: getComputedStyle(el).paddingBottom,
              end: el.scrollHeight - el.clientHeight - el.scrollTop };
          });
          expect(pane.bottom).toBeCloseTo(bottom, 0);
          // Beside the Android rail the 24px gesture inset already covers the 12px page gap.
          expect(pane.tail).toBe(os === 'android' ? '24px' : '12px');
          expect(pane.end).toBeLessThanOrEqual(1);
        }
      }
    } finally { await page.close(); }
  });

  it.each(['android', 'ios'])('%s orientation uses native receipts and leaves network settings untouched', async (os) => {
    const page = await fixture('page=display&os=' + os);
    try {
      const row = page.locator('[data-setting="screen-orientation"]');
      const toggle = row.getByRole('switch', { name: 'Follow Screen Orientation' });
      await toggle.click();
      expect(await toggle.getAttribute('aria-checked')).toBe('false');
      expect(await toggle.isDisabled()).toBe(true);
      await page.evaluate(() => (window as any).__platformSettings.changeLanguage('zh-CN'));
      await row.getByRole('switch', { name: '跟随屏幕方向' }).waitFor();
      await page.evaluate(() => (window as any).__platformSettings.changeLanguage('en-US'));
      await page.evaluate(() => (window as any).__platformSettings.orientationWrites[0].resolve());
      await page.waitForFunction(() => document.querySelector('[data-setting="screen-orientation"] [role="switch"]')?.getAttribute('aria-checked') === 'true');
      await toggle.click();
      await page.evaluate(() => (window as any).__platformSettings.orientationWrites[1].reject(new Error('Native write rejected')));
      await row.getByRole('status').filter({ hasText: 'Save failed' }).waitFor();
      expect(await row.textContent()).not.toContain('Native write rejected');
      expect(await toggle.getAttribute('aria-checked')).toBe('true');
      await toggle.click();
      await page.evaluate(() => (window as any).__platformSettings.orientationWrites[2].resolve());
      await page.waitForFunction(() => document.querySelector('[data-setting="screen-orientation"] [role="switch"]')?.getAttribute('aria-checked') === 'false');
      const calls = await page.evaluate(() => {
        const { orientationReads, orientationWrites, writes, saves } = (window as any).__platformSettings;
        return { orientationReads, native: orientationWrites.map(({ enabled }: { enabled: boolean }) => enabled), writes, saves };
      });
      expect(calls).toEqual({ orientationReads: 1, native: [true, false, false], writes: [], saves: [] });
    } finally { await page.close(); }
  });

  it('keeps notification permissions and backup credentials in settings help', async () => {
    const page = await browser.newPage();
    try {
      for (const [screen, id, title, details] of [
        ['display', 'notifications', 'System Notifications', /permission is requested.*not controlled by this switch/s],
        ['backup', 'system-backup', 'Allow System Backup of App Data', /including node credentials.*Android 9 or later.*screen lock/s],
      ] as const) {
        await page.goto(origin + '/__platform-settings?os=android&page=' + screen);
        const row = page.locator(`[data-setting="${id}"]`);
        expect(await row.innerText()).not.toMatch(details);
        await row.getByRole('button', { name: `View Details About ${title}` }).click();
        expect(await page.getByRole('dialog', { name: title }).innerText()).toMatch(details);
      }
    } finally { await page.close(); }
  });

  it('iOS keeps in-app auto-connect and hides Android boot and system VPN settings', async () => {
    const page = await browser.newPage({ hasTouch: true, viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__platform-settings?os=ios');
      const autoConnect = page.locator('[data-setting="auto-connect"]');
      const help = autoConnect.getByRole('button', { name: 'View Details About Auto-Connect on Startup' });
      expect(await autoConnect.innerText()).not.toContain('Restore the last exit node');
      await help.tap();
      const details = page.getByRole('dialog', { name: 'Auto-Connect on Startup' });
      expect(await details.innerText()).toContain('Restore the last exit node and takeover mode');
      await details.locator('.m-form-x').tap();
      await details.waitFor({ state: 'hidden' });
      expect(await autoConnect.getByRole('switch').getAttribute('aria-checked')).toBe('true');
      expect(await page.evaluate(() => (window as any).__platformSettings.writes)).toEqual([]);
      const startup = page.locator('[data-setting="auto-start"]');
      expect(await startup.count()).toBe(0);
      expect(await page.locator('[data-setting="boot-auto-connect"]').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__platformSettings.bootReads)).toBe(0);
      expect(await page.evaluate(() => (window as any).__platformSettings.bootWrites)).toEqual([]);
    } finally { await page.close(); }
  });

  it('returns from compact iOS details with a completed leading-edge swipe', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', hasTouch: true, isMobile: true, viewport: { width: 390, height: 844 } });
    try {
      const input = await page.context().newCDPSession(page);
      const swipe = async (x: number, y: number, dx: number, dy = 0, cancelled = false) => {
        await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
        for (const fraction of [0.25, 0.5, 1]) {
          await input.send('Input.dispatchTouchEvent', {
            type: 'touchMove', touchPoints: [{ x: x + dx * fraction, y: y + dy * fraction }],
          });
        }
        await input.send('Input.dispatchTouchEvent', { type: cancelled ? 'touchCancel' : 'touchEnd', touchPoints: [] });
      };
      const rtlFormEdge = async (form: Locator) => {
        const header = await form.locator('.m-form-head').boundingBox();
        if (!header) throw new Error('Expected a visible form header');
        return () => swipe(386, header.y + header.height / 2, -110);
      };
      await page.goto(origin + '/__platform-settings?os=ios&page=duo-detail&listFixture');
      const general = page.locator('[data-push="general"]');
      const back = page.getByRole('button', { name: 'Back', exact: true });
      await general.waitFor();
      await swipe(4, 200, 110);
      expect(await general.isVisible()).toBe(true);
      await general.click();
      await back.waitFor();
      await swipe(100, 200, 110);
      await swipe(4, 200, 25, 100);
      await swipe(4, 200, 110, 0, true);
      expect(await back.isVisible()).toBe(true);

      const passwordRow = page.locator('[data-setting="privacy-password"]');
      await page.waitForFunction(() => (window as any).__platformSettings.passwordReads.length > 0);
      await page.evaluate(() => (window as any).__platformSettings.passwordReads.at(-1).resolve(false));
      await passwordRow.getByRole('button', { name: 'Set Password' }).tap();
      const password = passwordRow.getByLabel('New password', { exact: true });
      await password.fill('fixture draft');
      await password.blur();
      await swipe(4, 200, 110);
      expect(await password.inputValue()).toBe('fixture draft');
      await passwordRow.getByRole('button', { name: 'Cancel' }).tap();
      await swipe(4, 200, 110);
      await general.waitFor({ timeout: 2_000 });

      await page.locator('[data-push="tun"]').tap();
      const exclusions = page.locator('[data-list-editor="tun-inbound-exclude"]');
      const bulkImport = exclusions.getByRole('button', { name: 'Bulk Import' });
      await bulkImport.tap();
      const draft = exclusions.locator('textarea');
      await draft.fill('192.0.2.0/24');
      await draft.blur();
      await swipe(4, 200, 110);
      expect(await draft.inputValue()).toBe('192.0.2.0/24');
      await bulkImport.tap();
      await swipe(4, 200, 110);
      await bulkImport.tap();
      expect(await draft.inputValue()).toBe('192.0.2.0/24');
      await exclusions.getByRole('button', { name: 'Cancel' }).tap();
      await swipe(4, 200, 110);
      await general.waitFor({ timeout: 2_000 });

      await page.evaluate(() => { document.documentElement.dir = 'rtl'; });
      await page.getByRole('button', { name: 'Routing', exact: true }).tap();
      const networks = page.getByRole('tab', { name: 'Networks 0', exact: true });
      await networks.tap();
      const add = page.getByRole('button', { name: 'New Profile', exact: true });
      await add.tap();
      const form = page.getByRole('dialog', { name: 'New Network Profile', exact: true });
      const name = form.locator('#mnp-name');
      await name.fill('Keep this draft');
      await name.blur();
      const swipeNetworkForm = await rtlFormEdge(form);
      const confirm = page.getByRole('dialog', { name: 'Discard changes?', exact: true });
      const cancel = confirm.getByRole('button', { name: 'Cancel', exact: true });
      const discard = confirm.getByRole('button', { name: 'Discard', exact: true });
      await swipeNetworkForm();
      await confirm.waitFor({ timeout: 2_000 });
      await swipeNetworkForm();
      expect(await confirm.count()).toBe(1);
      expect(await confirm.isVisible()).toBe(true);
      await cancel.tap();
      expect(await name.inputValue()).toBe('Keep this draft');
      await swipeNetworkForm();
      await discard.tap();
      await form.waitFor({ state: 'detached' });
      await add.waitFor();
      await swipe(386, 200, -110);
      expect(await networks.getAttribute('aria-selected')).toBe('true');
      expect(await add.isVisible()).toBe(true);

      await page.getByRole('tab', { name: /^DNS/ }).tap();
      await page.locator('.mr-dns-tabs').getByRole('tab', { name: 'Servers', exact: true }).tap();
      const dnsAdd = page.getByRole('button', { name: 'Add DNS Server', exact: true });
      await dnsAdd.tap();
      const dnsForm = page.getByRole('dialog', { name: 'Add DNS Server', exact: true });
      const dnsName = dnsForm.locator('#mdsf-name');
      await dnsName.fill('Keep this DNS draft');
      await dnsName.blur();
      const swipeDnsForm = await rtlFormEdge(dnsForm);
      await swipeDnsForm();
      await cancel.tap();
      expect(await dnsName.inputValue()).toBe('Keep this DNS draft');
      await swipeDnsForm();
      await discard.tap();
      await dnsForm.waitFor({ state: 'detached' });
      expect(await dnsAdd.isVisible()).toBe(true);
      await swipe(386, 200, -110);
      await networks.waitFor({ timeout: 2_000 });
    } finally { await page.close(); }
  }, 15_000);

  it('keeps macOS location authorization reachable with an empty Wi-Fi editor and rechecks on return', async () => {
    const page = await browser.newPage({ viewport: { width: 660, height: 780 } });
    page.setDefaultTimeout(7_000);
    try {
      await page.goto(origin + '/__platform-settings?page=desktop-wifi');
      await page.getByRole('button', { name: 'New Profile', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'New Network Profile' });
      const allow = dialog.getByRole('button', { name: 'Recognize Current Wi-Fi' });
      const saved = dialog.getByRole('button', { name: 'Saved Wi-Fi' });
      const settings = dialog.getByRole('button', { name: 'Open Location Services Settings' });
      const retry = dialog.getByRole('button', { name: 'Retry', exact: true });
      const reads = () => page.evaluate(() => (window as any).__platformSettings.macReads as boolean[]);
      const advance = (state: string, network?: string) => page.evaluate(([next, name]) => {
        const control = (window as any).__platformSettings;
        control.macPermission = next;
        control.macNetwork = name;
        control.resume();
      }, [state, network]);
      await allow.waitFor();
      expect((await reads()).every(Boolean)).toBe(true);
      expect(await saved.count()).toBe(0);
      expect(await dialog.getByText('No Wi-Fi names available.', { exact: false }).count()).toBe(0);
      await allow.press('Enter');
      await dialog.getByText('Polaris doesn’t have access', { exact: false }).waitFor();
      expect((await reads()).filter(value => !value)).toHaveLength(1);
      await settings.click();
      await dialog.getByRole('alert').getByText('Couldn’t open System Settings.', { exact: false }).waitFor();
      await settings.click();
      expect(await page.evaluate(() => (window as any).__platformSettings.macSettings)).toBe(2);
      await advance('servicesDisabled');
      await dialog.getByText('Location Services are off.', { exact: false }).waitFor();
      expect(await settings.isVisible()).toBe(true);
      await advance('restricted');
      await dialog.getByText('contact your device administrator', { exact: false }).waitFor();
      expect(await settings.count()).toBe(0);
      await advance('timedOut');
      await dialog.getByText('didn’t report location access in time', { exact: false }).waitFor();
      await advance('ipcError');
      await dialog.getByText('Couldn’t check location access.', { exact: false }).waitFor();
      expect(await retry.isVisible()).toBe(true);
      await advance('authorized', 'Office Wi-Fi');
      const connected = dialog.getByRole('group', { name: 'Connected Wi-Fi' });
      await connected.waitFor();
      expect(await connected.evaluate(group => {
        const caption = group.firstElementChild!;
        const heading = group.closest('.fld')!.querySelector('.fld-l')!;
        const button = group.querySelector('button')!.getBoundingClientRect();
        const captionStyle = getComputedStyle(caption);
        const headingStyle = getComputedStyle(heading);
        return parseFloat(captionStyle.fontSize) <= parseFloat(headingStyle.fontSize) &&
          Number(captionStyle.fontWeight) < Number(headingStyle.fontWeight) &&
          caption.getBoundingClientRect().bottom > button.top;
      })).toBe(true);
      expect(await allow.count()).toBe(0);
      expect(await settings.count()).toBe(0);
      expect(await retry.count()).toBe(0);
      expect(await dialog.getByRole('textbox', { name: 'Wi-Fi Names' }).count()).toBe(0);
      await dialog.getByRole('button', { name: '“Office Wi-Fi”' }).click();
      expect(await dialog.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
      expect((await reads()).filter(value => !value)).toHaveLength(1);

      await advance('authorized', 'Previous Wi-Fi');
      const previousWifi = dialog.getByRole('button', { name: '“Previous Wi-Fi”', exact: true });
      await previousWifi.waitFor();
      await page.evaluate('window.__platformSettings.holdMacRead = true');
      await advance('restricted');
      await page.waitForFunction('window.__platformSettings.releaseMacRead');
      await previousWifi.click({ force: true });
      expect(await dialog.getByRole('textbox', { name: 'Wi-Fi Names' }).count()).toBe(1);
      await page.evaluate('window.__platformSettings.holdWifiRead = true');
      await advance('authorized', 'Earlier Wi-Fi');
      await page.waitForFunction('window.__platformSettings.releaseWifiRead');
      await previousWifi.click({ force: true });
      expect(await dialog.getByRole('textbox', { name: 'Wi-Fi Names' }).count()).toBe(1);
      await advance('authorized', 'Current Wi-Fi');
      await dialog.getByRole('button', { name: '“Current Wi-Fi”' }).waitFor();
      await page.evaluate(async () => {
        (window as any).__platformSettings.releaseWifiRead();
        (window as any).__platformSettings.releaseMacRead();
        await new Promise(resolve => requestAnimationFrame(() => resolve(undefined)));
      });
      expect(await dialog.getByRole('button', { name: '“Earlier Wi-Fi”' }).count()).toBe(0);
      expect(await dialog.getByText('contact your device administrator', { exact: false }).count()).toBe(0);
      expect(await dialog.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
      expect((await reads()).filter(value => !value)).toHaveLength(1);
    } finally { await page.close(); }
  }, 20_000);

  it('distinguishes desktop Wi-Fi source failures from an empty list without losing usable names', async () => {
    const page = await browser.newPage({ viewport: { width: 980, height: 760 } });
    try {
      await page.goto(origin + '/__platform-settings?page=desktop-wifi&os=win');
      const add = page.getByRole('button', { name: 'New Profile', exact: true });
      await add.click();
      const form = page.getByRole('dialog', { name: 'New Network Profile' });
      const saved = form.getByRole('button', { name: 'Saved Wi-Fi', exact: true });
      const empty = form.getByText('No Wi-Fi names available. You can enter a name manually.');
      await empty.waitFor();
      expect(await saved.count()).toBe(0);
      await form.getByRole('button', { name: 'Close', exact: true }).click();
      await page.evaluate(() => {
        (window as any).__platformSettings.wifiChoices = { connected: [], saved: ['Office Wi-Fi'], connectedIssue: 'accessDenied' };
      });
      await add.click();
      await form.getByText('Access denied by the system.', { exact: true }).waitFor({ timeout: 3000 });
      expect(await empty.count()).toBe(0);
      expect(await form.getByRole('button', { name: 'Recognize Current Wi-Fi' }).count()).toBe(0);
      const candidate = form.getByRole('option', { name: '“Office Wi-Fi”' });
      expect(await candidate.count()).toBe(0);
      await saved.press('Enter');
      await candidate.waitFor();
      await page.keyboard.press('Escape');
      await candidate.waitFor({ state: 'detached' });
      expect(await saved.evaluate(button => document.activeElement === button)).toBe(true);
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).count()).toBe(0);
      await saved.press('Enter');
      await candidate.click();
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
      expect(await saved.count()).toBe(0);
      await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === 'Wi-Fi Names');

      await page.evaluate(() => {
        (window as any).__platformSettings.wifiChoices = {
          connected: [], saved: [], connectedIssue: 'serviceUnavailable', savedIssue: 'readFailed',
        };
      });
      await form.getByRole('button', { name: 'Retry', exact: true }).click();
      await form.getByText('The system Wi-Fi service is unavailable.', { exact: true }).waitFor();
      await form.getByText('Could not read the Wi-Fi list.', { exact: true }).waitFor();
      expect(await empty.count()).toBe(0);
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
      expect(await page.evaluate(() => (window as any).__platformSettings.macReads)).toEqual([]);
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.wifiChoices = { connected: ['After Settings'], saved: [] };
        control.resume();
      });
      await form.getByRole('button', { name: '“After Settings”' }).waitFor();
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
    } finally { await page.close(); }
  }, 20_000);

  it('keeps network scenes reachable on a narrow toolbar and requests Android permission only when tapped', async () => {
    const page = await browser.newPage({ hasTouch: true, isMobile: true, viewport: { width: 320, height: 710 } });
    page.setDefaultTimeout(3500);
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail&wifiFixture');
      await page.getByRole('button', { name: 'Routing', exact: true }).tap();
      const tabs = page.getByRole('tablist', { name: 'Routing' });
      await tabs.waitFor();
      await page.evaluate(() => {
        document.documentElement.dir = 'rtl';
        document.documentElement.style.fontSize = '22px';
      });
      expect(await tabs.evaluate(element => element.scrollWidth > element.clientWidth)).toBe(true);
      const networks = tabs.getByRole('tab', { name: 'Networks 1', exact: true });
      await networks.tap();
      const ask = page.getByRole('button', { name: 'Recognize Current Wi-Fi' });
      await ask.waitFor();
      await page.getByText('You’re on this network now', { exact: true }).waitFor();
      await page.evaluate('window.__platformSettings.stageWifiName()');
      await page.getByText('New Office Wi-Fi').waitFor();
      await page.getByText('Cannot confirm the current Wi-Fi network', { exact: true }).waitFor();
      expect(await page.evaluate('window.__platformSettings.wifiRequests')).toBe(0);
      await ask.tap();
      await page.getByText('To recognize the current Wi-Fi', { exact: false }).waitFor();
      expect(await ask.isVisible()).toBe(true);
      // A failed open never left the app, so the next focus must not reread the sources.
      const sourceReads = await page.evaluate('window.__platformSettings.sourceReads');
      await page.getByRole('button', { name: 'Open Android Settings' }).tap();
      await page.getByText('Could not open Android settings.', { exact: true }).waitFor();
      await page.evaluate(() => window.dispatchEvent(new Event('focus')));
      expect(await page.evaluate('window.__platformSettings.sourceReads')).toBe(sourceReads);
      await page.getByRole('button', { name: 'Open Android Settings' }).tap();
      expect(await page.evaluate('window.__platformSettings.wifiSettings')).toBe(2);
      await ask.tap();
      await ask.waitFor({ state: 'detached' });
      expect(await page.evaluate('window.__platformSettings.wifiRequests')).toBe(2);
      await tabs.getByRole('tab', { name: /^Routing\b/ }).tap();
      expect(await networks.getAttribute('aria-selected')).toBe('false');
      await networks.tap();
      expect(await networks.getAttribute('aria-selected')).toBe('true');
      await page.getByText('New Office Wi-Fi').waitFor();
      expect(await ask.count()).toBe(0);
      expect(await page.evaluate('window.__platformSettings.wifiRequests')).toBe(2);

      await page.getByRole('button', { name: 'New Profile', exact: true }).tap();
      const form = page.getByRole('dialog', { name: 'New Network Profile', exact: true });
      const entries = form.locator('[data-list-editor="mnp-ssids"]');
      const connected = form.getByRole('group', { name: 'Connected Wi-Fi' });
      const saved = form.getByRole('combobox', { name: 'Saved Wi-Fi', exact: true });
      const sheet = page.getByRole('dialog', { name: 'Saved Wi-Fi', exact: true });
      await connected.waitFor();
      expect(await page.evaluate('window.__platformSettings.wifiChoiceReads')).toBe(1);
      expect(await entries.getByRole('textbox').count()).toBe(0);
      expect(await sheet.count()).toBe(0);
      expect(await saved.evaluate(button => button.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
      await entries.getByRole('button', { name: 'Add', exact: true }).tap();
      const wifi = entries.getByRole('textbox', { name: 'Wi-Fi Names' });
      await wifi.focus();
      for (const direction of ['ltr', 'rtl']) {
        await page.evaluate(dir => { document.documentElement.dir = dir; }, direction);
        expect(await wifi.evaluate(input => {
          const style = getComputedStyle(input);
          const scrollport = input.closest('.m-form-body')!.getBoundingClientRect();
          const field = input.getBoundingClientRect();
          const reach = Math.max(0, parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset));
          return document.activeElement === input && style.outlineStyle !== 'none' &&
            field.left - reach >= scrollport.left && field.right + reach <= scrollport.right;
        })).toBe(true);
      }
      await wifi.fill('x'.repeat(33));
      expect(await connected.locator('bdi').allTextContents()).toEqual(['“  Current  ”']);
      await connected.getByRole('button', { name: /Current/ }).tap();
      expect(await entries.locator('[aria-invalid="true"]').inputValue()).toBe('x'.repeat(33));
      expect(await connected.getByRole('button', { name: /Current.*Already added/ }).isDisabled()).toBe(true);
      expect(await connected.evaluate(group => group.scrollWidth <= group.clientWidth &&
        group.querySelector('button')!.getBoundingClientRect().height >= 44)).toBe(true);
      await entries.locator('[aria-invalid="true"]').fill('   ');
      await entries.getByRole('textbox', { name: 'Wi-Fi Names' }).last().press('Enter');
      await saved.tap();
      expect(await sheet.getByRole('option').allTextContents()).toEqual(['“ current ”', `“${'و'.repeat(16)}”`]);
      expect(await sheet.evaluate(group => group.scrollWidth <= group.clientWidth)).toBe(true);
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.holdWifiRead = true;
        control.resume();
      });
      await page.waitForFunction('window.__platformSettings.releaseWifiRead');
      expect(await sheet.evaluate(dialog => dialog.contains(document.activeElement))).toBe(true);
      await page.evaluate(async () => {
        (window as any).__platformSettings.releaseWifiRead();
        await new Promise(resolve => requestAnimationFrame(() => resolve(undefined)));
      });
      expect(await sheet.evaluate(dialog => dialog.contains(document.activeElement))).toBe(true);
      await page.keyboard.press('Escape');
      await sheet.waitFor({ state: 'detached' });
      expect(await wifi.count()).toBe(2);
      expect(await saved.evaluate(button => document.activeElement === button)).toBe(true);
      await saved.tap();
      await sheet.waitFor();
      expect(await page.evaluate('window.__platformSettings.dismissTop()')).toBe(true);
      await sheet.waitFor({ state: 'detached' });
      expect(await form.isVisible()).toBe(true);
      expect(await wifi.count()).toBe(2);
      await saved.tap();
      await sheet.getByRole('option', { name: /current/ }).tap();
      await sheet.waitFor({ state: 'detached' });
      await wifi.nth(2).waitFor();
      expect(await wifi.evaluateAll(inputs => inputs.map(input => (input as HTMLInputElement).value)))
        .toEqual(['  Current  ', '   ', ' current ']);
      await saved.tap();
      await sheet.getByRole('option', { name: /و/ }).focus();
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.wifiChoices = { connected: ['  Current  '], saved: [] };
        control.resume();
      });
      await sheet.waitFor({ state: 'detached' });
      expect(await saved.count()).toBe(0);
      await page.waitForFunction(() => document.activeElement?.getAttribute('role') === 'group' &&
        document.activeElement?.getAttribute('aria-label') === 'Wi-Fi Names');
      expect(await wifi.count()).toBe(3);

      const name = form.locator('#mnp-name');
      await name.focus();
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        delete control.wifiChoices;
        control.resume();
      });
      await saved.waitFor();
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.wifiChoices = { connected: ['  Current  '], saved: [] };
        control.resume();
      });
      await saved.waitFor({ state: 'detached' });
      expect(await name.evaluate(input => input === document.activeElement)).toBe(true);
      expect(await page.evaluate('window.__platformSettings.wifiRequests')).toBe(2);
      expect(await page.evaluate('window.__platformSettings.wifiChoiceReads')).toBe(5);
    } finally { await page.close(); }
  }, 12_000);

  it('offers precise location permission from the first Android network profile without losing the draft', async () => {
    const page = await browser.newPage({ hasTouch: true, isMobile: true, viewport: { width: 360, height: 750 } });
    page.setDefaultTimeout(3_500);
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=duo-detail&firstWifiProfile');
      await page.getByRole('button', { name: 'Routing', exact: true }).tap();
      await page.getByRole('tab', { name: 'Networks 0', exact: true }).tap();
      const allow = page.getByRole('button', { name: 'Recognize Current Wi-Fi' });
      expect(await allow.count()).toBe(0);
      await page.getByRole('button', { name: 'New Profile', exact: true }).tap();
      const form = page.getByRole('dialog', { name: 'New Network Profile', exact: true });
      const name = form.locator('#mnp-name');
      const settings = form.getByRole('button', { name: 'Open Android Settings' });
      const empty = form.getByText('No Wi-Fi names available. You can enter a name manually.');
      await name.fill('Keep this profile');
      const counts = () => page.evaluate(() => {
        const control = (window as any).__platformSettings;
        return { requests: control.wifiRequests as Array<boolean | undefined>, reads: control.wifiChoiceReads as number };
      });
      const returnFromSettings = (issue: 'locationDisabled' | 'accessDenied') => page.evaluate(nextIssue => {
        (window as any).__platformSettings.wifiChoices = { connected: [], saved: [], connectedIssue: nextIssue };
        window.dispatchEvent(new Event('focus'));
        document.dispatchEvent(new Event('visibilitychange'));
      }, issue);
      await allow.waitFor();
      expect(await counts()).toEqual({ requests: [true], reads: 1 });
      expect(await empty.count()).toBe(0);
      expect(await settings.count()).toBe(0);
      await allow.tap();
      await form.getByText('To recognize the current Wi-Fi', { exact: false }).waitFor();
      expect(await name.inputValue()).toBe('Keep this profile');
      await settings.tap();
      await form.getByRole('alert').getByText('Could not open Android settings.').waitFor();
      await settings.tap();
      await returnFromSettings('locationDisabled');
      await form.getByText('Location is off.', { exact: false }).waitFor();
      expect(await settings.isVisible()).toBe(true);
      expect(await allow.count()).toBe(0);
      expect(await counts()).toEqual({ requests: [true, undefined], reads: 2 });

      await settings.tap();
      await returnFromSettings('accessDenied');
      await allow.waitFor();
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.allowWifiRequest = true;
        control.wifiChoices = { connected: ['Office Wi-Fi'], saved: [] };
      });
      await allow.tap();
      const office = form.getByRole('button', { name: '“Office Wi-Fi”' });
      await office.tap();
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
      expect(await name.inputValue()).toBe('Keep this profile');
      expect((await counts()).requests.filter(value => !value)).toHaveLength(2);

      await form.getByRole('button', { name: 'Cancel', exact: true }).tap();
      await page.getByRole('dialog', { name: 'Discard changes?', exact: true })
        .getByRole('button', { name: 'Discard', exact: true }).tap();
      await form.waitFor({ state: 'detached' });
      await page.evaluate(() => {
        (window as any).__platformSettings.wifiChoices = { connected: [], saved: [], connectedIssue: 'accessDenied' };
      });
      await page.getByRole('button', { name: 'New Profile', exact: true }).tap();
      await form.getByText('Access denied by the system.').waitFor();
      expect(await allow.count()).toBe(0);
      expect(await settings.count()).toBe(0);
      expect(await empty.count()).toBe(0);
      const retry = form.getByRole('button', { name: 'Retry', exact: true });
      await page.evaluate(() => {
        (window as any).__platformSettings.wifiChoices = { connected: ['Office Wi-Fi'], saved: [], connectedIssue: 'readFailed' };
      });
      await retry.tap();
      await form.getByText('Could not read the Wi-Fi list.').waitFor();
      await form.getByRole('button', { name: '“Office Wi-Fi”' }).tap();
      expect(await empty.count()).toBe(0);
      await page.evaluate(() => { delete (window as any).__platformSettings.wifiChoices; });
      await retry.tap();
      await empty.waitFor();
      expect(await allow.count()).toBe(0);
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
      const beforeReturn = await counts();
      await name.fill('Keep the second draft');
      await page.evaluate(() => window.dispatchEvent(new Event('focus')));
      expect(await counts()).toEqual(beforeReturn);
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.wifiGranted = false;
        control.wifiChoices = { connected: [], saved: [], connectedIssue: 'accessDenied' };
        control.resume();
      });
      await allow.waitFor();
      expect(await counts()).toEqual({ reads: beforeReturn.reads + 1, requests: [...beforeReturn.requests, true] });
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.wifiGranted = true;
        control.wifiChoices = { connected: ['After external Settings'], saved: [] };
        control.resume();
      });
      await form.getByRole('button', { name: '“After external Settings”' }).waitFor();
      expect(await counts()).toEqual({ reads: beforeReturn.reads + 2, requests: [...beforeReturn.requests, true] });
      expect(await name.inputValue()).toBe('Keep the second draft');
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('Office Wi-Fi');
    } finally { await page.close(); }
  }, 15_000);

  it('lets composing Escape stay in the iPhone editor, then handles normal Escape and restores focus', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
    page.setDefaultTimeout(5000);
    await page.route('**/*', route => route.request().url().startsWith(origin + '/') ? route.continue() : route.abort());
    try {
      await page.goto(origin + '/__platform-settings?os=ios&page=duo-detail&wifiFixture');
      await page.getByRole('button', { name: 'Routing', exact: true }).tap();
      await page.getByRole('tab', { name: 'Networks 1', exact: true }).tap();
      await page.getByRole('button', { name: 'New Profile', exact: true }).tap();
      const editor = page.getByRole('dialog', { name: 'New Network Profile', exact: true });
      const input = editor.locator('#mnp-name');
      await input.tap();
      const keyboard = await page.evaluateHandle(() => {
        const events: boolean[] = [];
        document.addEventListener('keydown', event => {
          if (event.key === 'Escape') events.push(event.isComposing);
        }, true);
        return events;
      });
      const cdp = await page.context().newCDPSession(page);
      await cdp.send('Input.imeSetComposition', { text: 'zhong', selectionStart: 5, selectionEnd: 5 });
      expect(await input.inputValue()).toBe('zhong');
      await cdp.send('Input.insertText', { text: '中' });
      expect(await input.inputValue()).toBe('中');

      const confirm = page.getByRole('dialog', { name: 'Discard changes?', exact: true });
      await cdp.send('Input.imeSetComposition', { text: 'wen', selectionStart: 3, selectionEnd: 3 });
      await page.keyboard.press('Escape');
      expect(await keyboard.jsonValue()).toEqual([true]);
      expect(await confirm.count()).toBe(0);
      expect(await input.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await input.inputValue()).toContain('中');

      // A CDP composition can stay active if Chromium did not cancel it itself.
      await cdp.send('Input.imeSetComposition', { text: '', selectionStart: 0, selectionEnd: 0 });
      await page.keyboard.press('Escape');
      expect(await keyboard.jsonValue()).toEqual([true, false]);
      await confirm.waitFor();
      await page.keyboard.press('Escape');
      await confirm.waitFor({ state: 'detached' });
      await input.and(page.locator(':focus')).waitFor();
      expect(await input.inputValue()).toContain('中');
      expect(await page.evaluate(() => {
        const f = (window as any).__platformSettings;
        return { writes: f.writes.length, saves: f.saves.length, wifiRequests: f.wifiRequests };
      })).toEqual({ writes: 0, saves: 0, wifiRequests: 0 });
    } finally { await page.close(); }
  });

  it('shows the current Wi-Fi inline on iOS without auto-selecting it or offering saved networks', async () => {
    const page = await browser.newPage({ hasTouch: true, isMobile: true, viewport: { width: 390, height: 750 } });
    try {
      await page.goto(origin + '/__platform-settings?os=ios&page=duo-detail&wifiFixture');
      await page.getByRole('button', { name: 'Routing', exact: true }).tap();
      await page.getByRole('tab', { name: 'Networks 1', exact: true }).tap();
      await page.evaluate(() => Object.assign((window as any).__platformSettings, {
        holdWifiRead: true, wifiChoices: { connected: ['Earlier iOS Wi-Fi'], saved: [] },
      }));
      await page.getByRole('button', { name: 'New Profile', exact: true }).tap();
      const form = page.getByRole('dialog', { name: 'New Network Profile', exact: true });
      const connected = form.getByRole('group', { name: 'Connected Wi-Fi' });
      const connect = connected.getByRole('button', { name: /Current/ });
      await page.waitForFunction('window.__platformSettings.releaseWifiRead');
      await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        control.wifiChoices = { connected: ['  Current  '], saved: [] };
        control.resume();
      });
      await connect.waitFor();
      await page.evaluate(async () => {
        (window as any).__platformSettings.releaseWifiRead();
        await new Promise(resolve => requestAnimationFrame(() => resolve(undefined)));
      });
      expect(await form.getByRole('button', { name: '“Earlier iOS Wi-Fi”' }).count()).toBe(0);
      expect(await page.evaluate('window.__platformSettings.wifiChoiceReads')).toBe(2);
      expect(await connected.evaluate(group => {
        const caption = group.firstElementChild!;
        const heading = group.closest('.m-form-row')!.querySelector('.m-form-label')!;
        const button = group.querySelector('button')!.getBoundingClientRect();
        return parseFloat(getComputedStyle(caption).fontSize) <= parseFloat(getComputedStyle(heading).fontSize) &&
          caption.getBoundingClientRect().bottom > button.top && button.height >= 44;
      })).toBe(true);
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).count()).toBe(0);
      expect(await form.getByRole('combobox', { name: 'Saved Wi-Fi' }).count()).toBe(0);
      expect(await form.getByRole('button', { name: 'Recognize Current Wi-Fi' }).count()).toBe(0);
      await connect.tap();
      expect(await form.getByRole('textbox', { name: 'Wi-Fi Names' }).inputValue()).toBe('  Current  ');
      expect(await form.getByRole('button', { name: /Current.*Already added/ }).isDisabled()).toBe(true);
      expect(await page.evaluate('window.__platformSettings.wifiRequests')).toBe(0);
    } finally { await page.close(); }
  }, 12_000);

  it('keeps Back in the Settings slot of the UIKit-guided Web rail', async () => {
    const page = await browser.newPage({ viewport: { width: 466, height: 678 } });
    try {
      await page.goto(origin + '/__platform-settings?os=ios&page=duo-detail');
      const publish = async (side: 'left' | 'right', guideHeight = 650) => {
        await page.evaluate(({ side, guideHeight }) => {
          const x = side === 'left' ? 20 : 382;
          document.documentElement.dataset.iosVerticalBarSide = side;
          window.__polarisIosViewport = {
            sequence: (window.__polarisIosViewport?.sequence ?? 0) + 1,
            value: { width: 466, height: 678, top: 12, [side]: 30, verticalBarSide: side,
              verticalBarLayout: guideHeight > 0 ? { frame: { x, y: 0, width: 64, height: guideHeight },
                statusBar: { x, y: 20, width: 64, height: 120 } } : undefined,
              reservedRegions: [{ kind: 'occlusion', x, y: 138, width: 64, height: 26 }] },
          };
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        }, { side, guideHeight });
        await page.waitForFunction(({ side, guideHeight }) => document.documentElement.dataset.mobileNavigationRail === side &&
          document.documentElement.style.getPropertyValue('--ios-nav-height') ===
            (guideHeight > 0 ? (guideHeight - 164) + 'px' : ''), { side, guideHeight });
      };
      await publish('right');
      const nav = page.locator('.m-nav');
      const capsule = nav.locator('.m-nav-tabs');
      const tabs = capsule.getByRole('button');
      const current = capsule.locator('[aria-current="page"]');
      // One plate sits centred on the selected tab.
      const centre = (el: Element) => { const r = el.getBoundingClientRect(); return [Math.round(r.x + r.width / 2), Math.round(r.y + r.height / 2)]; };
      const selected = await current.evaluate(centre);
      await expect.poll(() => capsule.locator('.m-nav-mark').evaluate(centre)).toEqual(selected);

      const general = page.locator('[data-push="general"]');
      const settings = capsule.getByRole('button', { name: 'Settings', exact: true });
      const settingsSlot = (await settings.boundingBox())!;
      await general.click();
      const back = page.getByRole('button', { name: 'Back', exact: true });
      const expectBackInRail = async (x: number, height: number) => {
        await expect.poll(() => nav.boundingBox()).toMatchObject({ x, y: 164, width: 64, height });
        expect(await tabs.count()).toBe(5);
        expect(await settings.getAttribute('aria-current')).toBe('page');
        expect(await back.getAttribute('data-back')).toBe('settings');
        expect(await capsule.locator('[data-back]').count()).toBe(0);
        expect(await page.getByRole('button', { name: 'Back', exact: true }).count()).toBe(1);
      };
      await expectBackInRail(382, 486);
      expect(await settings.boundingBox()).toEqual(settingsSlot);
      await page.waitForFunction(() => document.documentElement.dataset.pageTurn === undefined);
      expect(await back.evaluate(el => {
        const b = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2));
      })).toBe(true);

      await page.evaluate(() => { document.documentElement.dir = 'rtl'; });
      await publish('left', 310);
      await expectBackInRail(20, 146);
      for (const tab of await tabs.all()) {
        await tab.scrollIntoViewIfNeeded();
        expect(await tab.evaluate(el => {
          const { x, y, width, height } = el.getBoundingClientRect();
          const hit = document.elementFromPoint(x + width / 2, y + height / 2);
          return el.contains(hit);
        })).toBe(true);
      }
      await publish('left', 240);
      await expectBackInRail(20, 76);
      await publish('left', 0);
      await nav.waitFor();
      await back.waitFor();
      expect(await settings.getAttribute('aria-current')).toBe('page');

      await publish('right');
      await nav.getByRole('button', { name: 'Routing', exact: true }).click();
      await nav.getByRole('button', { name: 'Settings', exact: true }).click();
      await expectBackInRail(382, 486);
      await back.click();
      await general.waitFor();
      expect(await back.count()).toBe(0);
      expect(await current.and(capsule.getByRole('button', { name: 'Settings', exact: true })).count()).toBe(1);
      expect(await current.allTextContents()).toEqual(['']);

      await page.evaluate(() => { document.documentElement.dir = 'ltr'; });
      await nav.getByRole('button', { name: 'Routing', exact: true }).click();
      await page.getByRole('tab', { name: /^DNS/ }).click();
      for (const [destination, addLabel, formTitle] of [
        ['Servers', 'Add DNS Server', 'Add DNS Server'],
        ['Server Groups', 'Add DNS Server Group', 'Add DNS Server Group'],
      ]) {
        const section = page.locator('.mr-dns-tabs').getByRole('tab', { name: destination, exact: true });
        await section.click();
        expect(await section.getAttribute('aria-selected')).toBe('true');
        expect(await tabs.count()).toBe(5);
        expect(await back.count()).toBe(0);
        const add = page.getByRole('button', { name: addLabel, exact: true });
        const addBounds = (await add.boundingBox())!;
        expect(addBounds.x).toBeGreaterThanOrEqual(382);
        expect(addBounds.x + addBounds.width).toBeLessThanOrEqual(446);
        const navigation = await capsule.boundingBox();
        expect(addBounds.y + addBounds.height).toBeLessThanOrEqual(navigation!.y);
        await add.click();
        const form = page.getByRole('dialog', { name: formTitle, exact: true });
        await form.getByRole('button', { name: 'Cancel', exact: true }).click();
        expect(await section.getAttribute('aria-selected')).toBe('true');
      }
    } finally { await page.close(); }
  }, 10_000);

  it('keeps the p100 Android action and bottom navigation distinct and touchable', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 760 }, isMobile: true, hasTouch: true });
    page.setDefaultTimeout(3000);
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=apps&dnsFixture');
      await page.getByRole('tab', { name: /^DNS/ }).click();
      await page.locator('.mr-dns-tabs').getByRole('tab', { name: 'Servers', exact: true }).click();
      const nav = page.locator('.m-dock > .m-nav');
      const active = nav.locator('[aria-current="page"]');
      const action = page.locator('.floating-action-dock').getByRole('button', { name: 'Add DNS Server', exact: true });
      await action.waitFor();
      expect(await nav.evaluate(el => getComputedStyle(el).borderTopLeftRadius)).toBe('26px');
      const mark = (await nav.locator('.m-nav-mark').boundingBox())!, tab = (await active.boundingBox())!;
      expect(mark.width).toBe(mark.height);
      expect(Math.abs(mark.x + mark.width / 2 - tab.x - tab.width / 2)).toBeLessThan(1);
      expect(mark.y).toBeGreaterThanOrEqual((await nav.boundingBox())!.y);
      for (const width of [390, 320]) {
        await page.setViewportSize({ width, height: 760 });
        for (const dir of ['ltr', 'rtl']) {
          await page.evaluate(value => { document.documentElement.dir = value; }, dir);
          const navRect = (await nav.boundingBox())!;
          const actionRect = (await action.boundingBox())!;
          const edges = [navRect.x, navRect.x + navRect.width, actionRect.x, actionRect.x + actionRect.width];
          expect(Math.min(...edges)).toBeGreaterThanOrEqual(8);
          expect(Math.max(...edges)).toBeLessThanOrEqual(width - 8);
          expect(dir === 'ltr' ? actionRect.x - navRect.x - navRect.width : navRect.x - actionRect.x - actionRect.width).toBeGreaterThanOrEqual(7.9);
          expect(actionRect.width).toBeGreaterThanOrEqual(44);
          expect(await nav.getByRole('button').evaluateAll(elements => elements.every(el => {
            const rect = el.getBoundingClientRect();
            return rect.width >= 44 && rect.height >= 44 && el.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
          }))).toBe(true);
        }
      }
      await action.click();
      const form = page.getByRole('dialog', { name: 'Add DNS Server', exact: true });
      await form.waitFor();
      await form.getByRole('button', { name: 'Cancel', exact: true }).click();
      await action.waitFor();
      await page.evaluate(() => {
        document.documentElement.style.setProperty('--safe-l', '24px');
        document.documentElement.style.setProperty('--safe-r', '24px');
      });
      await action.waitFor({ state: 'detached' });
      await page.getByRole('button', { name: 'Add DNS Server', exact: true }).waitFor();
    } finally { await page.close(); }
  }, 10_000);

  it('DNS resources adapt to available width and keep one card in the first track', async () => {
    const page = await browser.newPage({ viewport: { width: 720, height: 820 } });
    try {
      await page.goto(origin + '/__platform-settings?os=android&page=apps&dnsFixture');
      await page.getByRole('tab', { name: /^DNS/ }).click();
      const resources = page.locator('.mr-dns-resource-screen .mr-scene-grid');
      const open = async (name: string) => {
        await page.locator('.mr-dns-tabs').getByRole('tab', { name, exact: true }).click();
        await resources.locator('article').first().waitFor();
      };
      await open('Servers');
      const rows = resources.locator(':scope > article');
      const builtinName = 'Built-In Domestic DNS';
      const builtin = resources.getByRole('article', { name: builtinName, exact: true });
      const refs = builtin.getByRole('button', { name: /^\d+ references?$/ });
      await refs.click({ timeout: 2_500 });
      const details = page.getByRole('dialog', { name: builtinName, exact: true });
      const group = details.locator('section').filter({
        has: page.getByRole('heading', { name: 'Server Groups', exact: true }),
      });
      const name = group.getByRole('listitem').filter({ hasText: '远程竞速' });
      await name.waitFor({ timeout: 2_500 });
      expect(await group.getByRole('listitem').allTextContents()).toEqual(['远程竞速']);
      expect(await builtin.getByRole('button', { name: 'Delete', exact: true }).count()).toBe(0);
      await page.keyboard.press('Escape');
      await details.waitFor({ state: 'hidden' });
      expect(await refs.evaluate(button => button === button.ownerDocument.activeElement)).toBe(true);
      const layout = () => rows.evaluateAll(nodes => nodes.map(node => {
        const { x, y } = node.getBoundingClientRect();
        return { x, y };
      }));
      const wide = await layout();
      expect(wide[1].y).toBe(wide[0].y);
      expect(wide[1].x).toBeGreaterThan(wide[0].x);
      await page.evaluate(() => document.documentElement.style.setProperty('--font-scale', '2'));
      const scaled = await layout();
      expect(scaled[1].x).toBe(scaled[0].x);
      expect(scaled[1].y).toBeGreaterThan(scaled[0].y);
      await page.setViewportSize({ width: 320, height: 820 });
      expect(await resources.evaluate(node => node.scrollWidth)).toBe(await resources.evaluate(node => node.clientWidth));
      await page.evaluate(() => document.documentElement.style.removeProperty('--font-scale'));
      await page.setViewportSize({ width: 900, height: 820 });
      await open('Server Groups');
      expect(await rows.count()).toBe(1);
      // The approved DNS layout leaves the other track free when only one group exists.
      const tracks = await resources.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(/\s+/).map(parseFloat));
      expect(tracks).toHaveLength(2);
      expect((await rows.first().boundingBox())?.width).toBeCloseTo(tracks[0], 1);
      expect(await resources.evaluate(el => el.scrollWidth)).toBe(await resources.evaluate(el => el.clientWidth));
    } finally { await page.close(); }
  }, 10_000);

  it('Android startup status remains authoritative and changing it writes then rereads native state', async () => {
    const page = await fixture('os=android&vpnSettingsBridge');
    try {
      const vpn = page.locator('[data-setting="boot-auto-connect"]');
      await vpn.getByRole('button', { name: 'View Details About Always-On VPN (System Settings)' }).click();
      const details = page.getByRole('dialog', { name: 'Always-On VPN (System Settings)' });
      expect(await details.innerText()).toContain('Network & internet → VPN → Polaris → Always-on VPN');
      expect(await page.evaluate(() => (window as any).__platformSettings.vpnSettingsRequests)).toEqual([]);
      await details.locator('.m-form-x').click();
      const open = vpn.getByRole('button', { name: 'Open', exact: true });
      await page.evaluate(() => { (window as any).__platformSettings.vpnSettingsReply = 'failed'; });
      await open.click();
      const error = vpn.locator('[data-write-error="boot-auto-connect"]');
      await error.filter({ hasText: 'Follow the steps in this setting’s help.' }).waitFor();
      await page.evaluate(() => { (window as any).__platformSettings.vpnSettingsReply = 'ok'; });
      await open.click();
      await error.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__platformSettings.vpnSettingsRequests)).toEqual(['open', 'open']);
      const toggle = page.locator('[data-setting="auto-start"]').getByRole('switch');
      await page.waitForFunction(() => document.querySelector('[data-setting="auto-start"] [role="switch"]')?.getAttribute('aria-checked') === 'true');
      await toggle.click();
      await page.waitForFunction(() => (window as any).__platformSettings.bootReads === 2);
      expect(await toggle.getAttribute('aria-checked')).toBe('false');
      expect(await page.evaluate(() => (window as any).__platformSettings.bootWrites)).toEqual([false]);
      expect(await page.evaluate(() => (window as any).__platformSettings.writes)).toEqual([{ autoStart: false }]);
    } finally { await page.close(); }
  });

  it.each(['ios', 'android'])('%s shows the appropriate artifact license guidance in About', async (os) => {
    const page = await fixture(`os=${os}&page=about&aboutLinks`);
    try {
      const source = page.locator('[data-setting="license-source"]');
      const artifact = page.locator('[data-setting="license-artifact"]');
      expect(await source.innerText()).toContain('MIT');
      if (os === 'ios') {
        expect(await artifact.innerText()).toContain('See NOTICE for third-party components');
        expect(await artifact.innerText()).not.toMatch(/Android|libbox|GPLv3/);
      } else {
        expect(await artifact.innerText()).toMatch(/GPLv3.*Android.*libbox/);
      }
      expect(await page.locator('[data-external="license"]').getAttribute('type')).toBe('button');
      expect(await page.locator('[data-external="notice"]').getAttribute('type')).toBe('button');
      const hero = page.locator('[data-setting="about-version"]');
      await hero.getByText('v1.0.0 · sing-box 1.15.0').waitFor();
      expect(await hero.getByRole('heading', { name: 'Polaris' }).isVisible()).toBe(true);
      expect(await hero.locator('img').evaluate(img => img instanceof HTMLImageElement && img.complete && img.naturalWidth > 0)).toBe(true);
      expect(await hero.innerText()).toMatch(/Zero telemetry.*uninstalling removes all of this app's data/s);
      expect(await hero.locator('[aria-haspopup=dialog]').count()).toBe(0);
      expect(await page.locator('[data-external=issues]').count()).toBe(1);
      expect(await page.locator('[data-external=releases]').count()).toBe(os === 'android' ? 1 : 0);
      const expected = os === 'android' ? ['releases', 'issues', 'license', 'notice'] : ['issues', 'license', 'notice'];
      for (const id of ['about-version', 'license-source', 'license-artifact', ...expected]) {
        const row = page.locator(`[data-setting="${id}"]`);
        const geometry = await row.evaluate(el => {
          const style = getComputedStyle(el);
          return { minHeight: style.minHeight, boxSizing: style.boxSizing, height: el.getBoundingClientRect().height };
        });
        expect(geometry).toMatchObject({ minHeight: '48px', boxSizing: 'border-box' });
        expect(geometry.height).toBeGreaterThanOrEqual(48);
      }
      for (const id of expected) await page.locator(`[data-external="${id}"]`).click();
      const root = 'https://github.com/polaris-arch/Polaris/';
      const suffix = { releases: 'releases', issues: 'issues', license: 'blob/polaris-main/LICENSE', notice: 'blob/polaris-main/NOTICE' };
      expect(await page.evaluate(() => (window as any).__platformSettings.openedUpdateDestinations))
        .toEqual(expected.map(id => root + suffix[id as keyof typeof suffix]));
      await page.locator('[data-write-error=notice]').waitFor();
      expect(await page.locator('[data-write-error=notice]').innerText()).not.toContain('Fixture rejected');
      expect(await page.evaluate(() => (window as any).__platformSettings.writes)).toEqual([]);
    } finally { await page.close(); }
  });

  it.each(['ios', 'android'])('%s exposes backup switches with row names and checked states', async (os) => {
    const page = await fixture(`os=${os}&page=backup&backupSwitches`);
    try {
      const row = (id: string) => page.locator(`[data-setting="${id}"]`);
      const sw = (id: string, name: string, checked: boolean) => row(id).getByRole('switch', { name, exact: true, checked });
      const toggle = row('backup-select-all').getByRole('checkbox', { name: 'Select All', exact: true });
      await expect.poll(() => toggle.getAttribute('aria-checked')).toBe('true');
      const knobPosition = () => toggle.evaluate(button => {
        const track = button.firstElementChild!;
        return track.firstElementChild!.getBoundingClientRect().left - track.getBoundingClientRect().left;
      });
      const fullPosition = await knobPosition();
      await toggle.click();
      await sw('backup-manualNodes', 'Manual Nodes', false).waitFor();
      expect(await toggle.getAttribute('aria-checked')).toBe('false');
      expect(await knobPosition()).toBeLessThan(fullPosition);
      await sw('backup-manualNodes', 'Manual Nodes', false).click();
      await sw('backup-manualNodes', 'Manual Nodes', true).waitFor();
      expect(await toggle.getAttribute('aria-checked')).toBe('mixed');
      expect(await knobPosition()).toBe(fullPosition);
      await toggle.press('Space');
      await expect.poll(() => toggle.getAttribute('aria-checked')).toBe('true');
      expect(await toggle.evaluate(el => el.ownerDocument.activeElement === el)).toBe(true);
      if (os === 'android') {
        const system = sw('system-backup', 'Allow System Backup of App Data', false);
        await system.click();
        await sw('system-backup', 'Allow System Backup of App Data', true).waitFor();
        expect(await page.evaluate(() => (window as any).__platformSettings.systemBackupSetting)).toBe(true);
      }
      await row('backup-actions').getByRole('button', { name: /import/i }).click();
      await sw('backup-import-manualNodes', 'Manual Nodes', true).waitFor();
      const blocked = sw('backup-import-meshRouting', 'Mesh Routing Policy', false);
      expect(await blocked.getAttribute('aria-haspopup')).toBe('dialog');
      expect(await row('backup-import-meshRouting').innerText()).not.toContain('cannot be restored');
      await blocked.click();
      const reason = page.getByRole('dialog', { name: 'Mesh Routing Policy' });
      const en = (await import('@/i18n/locales/en-US.json')).default;
      expect(await reason.innerText()).toContain(en.backupImport.meshRoutingBlocked);
      await reason.getByRole('button', { name: 'Close', exact: true }).click();
      expect(await blocked.getAttribute('aria-checked')).toBe('false');
      await sw('backup-import-manualNodes', 'Manual Nodes', true).click();
      await sw('backup-import-manualNodes', 'Manual Nodes', false).waitFor();
    } finally { await page.close(); }
  });

  it('iOS hides Android system backup and retains the manual export and import actions', async () => {
    const page = await fixture('os=ios&page=backup');
    try {
      const row = page.locator('[data-setting="system-backup"]');
      expect(await row.count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__platformSettings.backupReads)).toBe(0);
      expect(await page.locator('[data-setting="backup-actions"]').getByRole('button').count()).toBeGreaterThan(0);
    } finally { await page.close(); }
  });

  it('unread or failed password state never claims unset and retry resolves an actual saved password', async () => {
    const page = await fixture('os=ios');
    try {
      const row = page.locator('[data-setting="privacy-password"]');
      expect(await row.textContent()).toContain('The lock password status has not been read yet.');
      expect(await row.textContent()).not.toContain('Not set');
      await page.waitForFunction(() => (window as any).__platformSettings.passwordReads.length === 1);
      await page.evaluate(() => (window as any).__platformSettings.passwordReads[0].reject(new Error('private backend detail')));
      const readError = page.locator('[data-write-error="auto-privacy-mode"]');
      await readError.waitFor();
      expect(await readError.textContent()).toBe('Could not read the privacy lock status. Please retry.');
      expect(await readError.textContent()).not.toContain('private backend detail');
      expect(await row.textContent()).not.toContain('private backend detail');
      expect(await row.textContent()).not.toContain('Not set');
      await row.getByRole('button', { name: 'Retry', exact: true }).click();
      await page.waitForFunction(() => (window as any).__platformSettings.passwordReads.length === 2);
      await page.evaluate(() => (window as any).__platformSettings.passwordReads[1].resolve(true));
      await row.getByRole('button', { name: 'Change Password', exact: true }).waitFor();
      expect(await row.textContent()).toContain('password required after idle');
      expect(await readError.count()).toBe(0);
    } finally { await page.close(); }
  });

  it('relocalizes the desktop download failure and the next background frame without resubscribing', async () => {
    const zh = (await import('@/i18n/locales/zh-CN.json')).default;
    const en = (await import('@/i18n/locales/en-US.json')).default;
    const page = await browser.newPage();
    try {
      await page.goto(origin + '/__platform-settings?page=desktop-update');
      await page.waitForFunction(() => (window as any).__platformSettings.updateProgressReads === 1);
      await page.evaluate(() => (window as any).__platformSettings.emitUpdateProgress({
        status: 'error', errorCode: 'downloadFailed', errorDetail: 'private fixture path',
      }));

      const error = page.locator('[data-us="error"]');
      await error.getByText(en.settings.update.err.downloadFailed, { exact: true }).waitFor();
      await page.evaluate(() => (window as any).__platformSettings.changeLanguage('zh-CN'));
      await error.getByText(zh.settings.update.err.downloadFailed, { exact: true }).waitFor();

      await page.evaluate(() => (window as any).__platformSettings.emitUpdateProgress({ status: 'error' }));
      await error.getByText(zh.settings.update.downloadInterrupted, { exact: true }).waitFor();
      expect(await error.innerText()).not.toContain('private fixture path');
      expect(await page.evaluate(() => {
        const control = (window as any).__platformSettings;
        return [control.updateProgressReads, control.updateListenerCount()];
      })).toEqual([1, 1]);
    } finally { await page.close(); }
  }, 15_000);

  it('skip only updates the session after successful void completion; rejected skip stays retryable', async () => {
    const page = await fixture('os=android&page=update');
    try {
      const skip = page.getByRole('button', { name: 'Skip This Version', exact: true });
      await skip.click();
      await page.waitForFunction(() => (window as any).__platformSettings.skipCalls.length === 1);
      await page.evaluate(() => (window as any).__platformSettings.skipCalls[0].reject(new Error('private service path')));
      const error = page.locator('[data-write-error="app-update"]');
      await error.waitFor();
      expect(await error.textContent()).toBe('Could not skip this version');
      expect(await skip.count()).toBe(1);
      await skip.click();
      await page.waitForFunction(() => (window as any).__platformSettings.skipCalls.length === 2);
      await page.evaluate(() => (window as any).__platformSettings.skipCalls[1].resolve());
      await skip.waitFor({ state: 'detached' });
      expect(await page.locator('[data-write-error="app-update"]').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__platformSettings.skipCalls.map((call: any) => call.version))).toEqual(['9.8.7', '9.8.7']);
    } finally { await page.close(); }
  });

  it.each([
    ['appStore&storeId=900000001', 'Updates are managed by the App Store', 'View Polaris in the App Store', 'https://apps.apple.com/app/id900000001'],
    ['appStore', 'Updates are managed by the App Store', null, null],
    ['testFlight', 'Open TestFlight and select Polaris', 'View TestFlight in the App Store', 'https://apps.apple.com/app/testflight/id899247664'],
    ['development', 'Install a newer development build', null, null],
    ['other', 'Check for updates through the source that installed this app', null, null],
    ['unavailable', 'Couldn’t confirm how this app was installed', null, null],
  ] as const)('iOS updates use the installation source (%s)', async (source, message, action, url) => {
    const page = await fixture('os=ios&page=root&updateSource=' + source);
    try {
      await page.setViewportSize({ width: 360, height: 780 });
      const updateEntry = page.locator('[data-push="update"]');
      await updateEntry.waitFor();
      expect(await page.locator('[data-push="app-update-available"]').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__platformSettings.iosSourceReads)).toBe(0);
      await updateEntry.click();
      const updateRow = page.locator('[data-setting="app-update"]');
      await updateRow.getByText(message, { exact: false }).waitFor();
      await updateRow.getByText('v1.0.0', { exact: true }).waitFor();
      expect(await page.locator('[data-setting="update-channel"], [data-setting="auto-download-update"], [data-setting="app-reinstall"]').count()).toBe(0);
      expect(await updateRow.getByRole('button').count()).toBe(action ? 1 : 0);
      if (action) await updateRow.getByRole('button', { name: action, exact: true }).click();
      expect(await page.locator('[data-setting="rule-resource-interval"]').count()).toBe(1);
      expect(await page.locator('[data-setting="update-interval"]').count()).toBe(1);
      if (source === 'testFlight') {
        const status = updateRow.getByRole('status');
        const messages = new Set<string>();
        for (const language of ['zh-CN', 'zh-TW', 'ru', 'fa', 'en-US']) {
          await page.evaluate((next) => (window as any).__platformSettings.changeLanguage(next), language);
          await page.waitForFunction((next) => document.documentElement.lang === next, language);
          const text = await status.innerText();
          expect(text).not.toContain('mobileSettings.update.ios.');
          messages.add(text);
          expect(await page.locator('html').getAttribute('dir')).toBe(language === 'fa' ? 'rtl' : 'ltr');
          expect(await updateRow.getByRole('button').evaluate((button) => button.scrollWidth <= button.clientWidth)).toBe(true);
        }
        expect(messages.size).toBe(5);
      }
      expect(await page.evaluate(() => {
        const { updateChecks, updateProgressReads, iosSourceReads, openedUpdateDestinations } = (window as any).__platformSettings;
        return { updateChecks, updateProgressReads, iosSourceReads, openedUpdateDestinations };
      })).toEqual({ updateChecks: 0, updateProgressReads: 0, iosSourceReads: 1, openedUpdateDestinations: url ? [url] : [] });
    } finally { await page.close(); }
  });

  it.each(['android', 'ios'])('%s settings opens TUN without a VPN authorization row', async (os) => {
    const page = await fixture('os=' + os + '&page=root');
    try {
      const tun = page.locator('[data-push="tun"]');
      expect(await page.locator('[data-setting="vpn-authorization"]').count()).toBe(0);
      await tun.click();
      await page.locator('[data-setting="tun-mtu"]').waitFor();
    } finally { await page.close(); }
  });

  it('iOS custom app keeps domain/IP resources and save while omitting the Android package picker', async () => {
    const page = await fixture('os=ios&page=app-add');
    try {
      const form = page.getByRole('dialog', { name: 'Add Custom App', exact: true });
      await form.getByText('youtube', { exact: true }).waitFor();
      expect(await form.getByRole('button', { name: 'Apps', exact: true }).count()).toBe(0);
      expect(await form.getByRole('button', { name: 'Domain sets', exact: true }).getAttribute('aria-pressed')).toBe('true');
      expect(await form.getByRole('button', { name: 'IP sets', exact: true }).count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__platformSettings.installedReads)).toBe(0);
      expect(await page.getByRole('listbox', { name: 'Match by App', exact: true }).count()).toBe(0);
      await form.getByText('Domain / IP only · resource required', { exact: true }).waitFor();
      await form.getByRole('button', { name: 'Matching Details', exact: true }).click();
      const details = page.getByRole('dialog', { name: 'Matching Details', exact: true });
      const guidance = await details.textContent();
      expect(guidance).toContain('domain or IP address');
      expect(guidance).toContain('Download the corresponding rule resources');
      await details.getByRole('button', { name: 'Close', exact: true }).click();
      await details.waitFor({ state: 'detached' });
      await form.locator('#maa-name').fill('iOS video');
      await form.getByText('youtube', { exact: true }).click();
      await form.getByRole('button', { name: 'Add Custom App', exact: true }).click();
      await page.waitForFunction(() => (window as any).__platformSettings.saves.length === 1);
      const presets = await page.evaluate(() => (window as any).__platformSettings.saves[0].customAppPresets);
      expect(presets).toHaveLength(1);
      expect(presets[0].geositeTags).toEqual(['youtube']);
      expect(presets[0].packageNames).toBeUndefined();
    } finally { await page.close(); }
  });

  it.each(['ios', 'android'])('%s caches only the selected icon source when saving a custom app', async (os) => {
    const page = await fixture('os=' + os + '&page=app-add');
    try {
      const form = page.getByRole('dialog', { name: 'Add Custom App', exact: true });
      const tabs = form.getByRole('group', { name: 'Icon Method' });
      await form.locator('#maa-name').fill('Sample');
      expect(await form.locator('.aad-icon-preview').textContent()).toBe('S');
      await tabs.getByText('Emoji').click();
      await form.getByRole('button', { name: '🎬', exact: true }).click();
      expect(await form.locator('.aad-icon-preview').textContent()).toBe('🎬');
      expect(await page.evaluate(() => (window as any).__platformSettings.galleryReads)).toBe(0);
      await tabs.getByText('Online Icon').click();
      await form.getByRole('button', { name: 'Fixture logo' }).click();
      await tabs.getByText('URL').click();
      await form.getByRole('textbox', { name: 'URL' }).fill('https://example.test/user.png');
      if (os === 'android') await tabs.getByText('Online Icon').click();
      await form.getByRole('button', { name: 'Domain sets', exact: true }).click();
      await form.getByRole('option', { name: /^youtube/ }).click();
      await form.getByRole('button', { name: 'Add Custom App', exact: true }).click();
      await page.waitForFunction(() => (window as any).__platformSettings.saves.length === 1);
      const { galleryReads, iconWrites, preset } = await page.evaluate(() => {
        const c = (window as any).__platformSettings;
        return { galleryReads: c.galleryReads, iconWrites: c.iconWrites, preset: c.saves[0].customAppPresets[0] };
      });
      expect(galleryReads).toBe(1);
      expect(iconWrites).toEqual([{ id: preset.id, url: os === 'android' ? 'https://example.test/logo.png' : 'https://example.test/user.png' }]);
      expect(preset).toMatchObject({ emoji: 'S', iconUrl: 'polaris-icon://c/' + preset.id + '.png' });
    } finally { await page.close(); }
  });

  it.each(['ios', 'android'])('%s custom app rejects an empty match and accepts GeoIP alone', async (os) => {
    const page = await fixture('os=' + os + '&page=app-add&appAddValidation');
    try {
      const form = page.getByRole('dialog', { name: 'Add Custom App', exact: true });
      const name = form.getByRole('textbox', { name: 'Name', exact: true });
      const candidates = form.getByRole('listbox');
      const add = form.getByRole('button', { name: 'Add Custom App', exact: true });
      const geoip = form.getByRole('button', { name: 'IP sets', exact: true });
      const nameError = 'Please enter an app name';
      const matchError = 'Please fill in at least one match condition';
      const saveCount = () => page.evaluate(() => (window as any).__platformSettings.saves.length);
      const description = (target: Locator) => target.evaluate(el => {
        const ref = el.getAttribute('aria-describedby');
        return ref ? document.getElementById(ref)?.textContent ?? null : null;
      });

      await candidates.getByRole('option', { name: os === 'android' ? /^Fixture app/ : /^youtube/ }).waitFor();
      expect(await name.getAttribute('aria-required')).toBe('true');
      expect(await candidates.getAttribute('aria-required')).toBeNull();
      expect(await name.getAttribute('aria-invalid')).toBeNull();
      expect(await candidates.getAttribute('aria-invalid')).toBeNull();
      expect(await form.getByRole('alert').count()).toBe(0);
      await add.press('Enter');
      const alerts = form.getByRole('alert');
      await alerts.filter({ hasText: nameError }).waitFor();
      await alerts.filter({ hasText: matchError }).waitFor();
      expect(await add.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await name.getAttribute('aria-invalid')).toBe('true');
      expect(await candidates.getAttribute('aria-invalid')).toBe('true');
      expect(await description(name)).toBe(nameError);
      expect(await description(candidates)).toBe(matchError);
      expect(await saveCount()).toBe(0);

      await name.fill('Fixture validation app');
      expect(await name.getAttribute('aria-invalid')).toBeNull();
      expect(await description(name)).toBeNull();
      expect(await description(candidates)).toBe(matchError);
      await geoip.click();
      const ip = candidates.getByRole('option', { name: /^fixture-private/ });
      expect(await ip.textContent()).toContain('Not available locally');
      await ip.click();
      expect(await ip.getAttribute('aria-selected')).toBe('true');
      expect(await candidates.getAttribute('aria-required')).toBeNull();
      expect(await candidates.getAttribute('aria-invalid')).toBeNull();
      expect(await description(candidates)).toBeNull();
      expect(await alerts.count()).toBe(0);
      expect(await saveCount()).toBe(0);
      await add.press('Enter');
      await page.waitForFunction(() => (window as any).__platformSettings.saves.length === 1);
      const presets = await page.evaluate(() => (window as any).__platformSettings.saves[0].customAppPresets);
      expect(presets).toHaveLength(1);
      expect(presets[0]).toMatchObject({ name: 'Fixture validation app', geositeTags: [], geoipTags: ['fixture-private'] });
      expect(presets[0]).not.toHaveProperty('packageNames');
    } finally { await page.close(); }
  }, 30_000);

  it('Android keeps app and resource selections across tabs and saves an app ID alone', async () => {
    const page = await fixture('os=android&page=app-add&appAddValidation');
    try {
      const form = page.getByRole('dialog', { name: 'Add Custom App', exact: true });
      const packages = form.getByRole('listbox', { name: 'Match by App', exact: true });
      const installed = packages.getByRole('option', { name: /Fixture app/ });
      await installed.waitFor();
      const appTab = form.getByRole('button', { name: 'Apps', exact: true });
      expect(await appTab.getAttribute('aria-pressed')).toBe('true');
      expect(await page.evaluate(() => (window as any).__platformSettings.installedReads)).toBe(1);
      await installed.click();
      const domainTab = form.getByRole('button', { name: 'Domain sets', exact: true });
      await domainTab.click();
      expect(await packages.count()).toBe(0);
      await form.getByRole('option', { name: /^youtube/ }).click();
      await form.getByRole('button', { name: 'IP sets', exact: true }).click();
      expect(await form.getByRole('option', { name: /^youtube/ }).count()).toBe(0);
      await form.getByRole('button', { name: /^Remove.*youtube/i }).click();
      await domainTab.click();
      expect(await form.getByRole('option', { name: /^youtube/ }).getAttribute('aria-selected')).toBe('false');
      await appTab.click();
      expect(await installed.getAttribute('aria-selected')).toBe('true');
      expect(await page.evaluate(() => (window as any).__platformSettings.installedReads)).toBe(1);
      await form.locator('#maa-name').fill('Android video');
      await form.getByRole('button', { name: 'Add Custom App', exact: true }).click();
      await page.waitForFunction(() => (window as any).__platformSettings.saves.length === 1);
      const presets = await page.evaluate(() => (window as any).__platformSettings.saves[0].customAppPresets);
      expect(presets).toHaveLength(1);
      expect(presets[0].packageNames).toEqual(['fixture.app']);
      expect(presets[0].geositeTags).toEqual([]);
      expect(presets[0]).not.toHaveProperty('geoipTags');
    } finally { await page.close(); }
  });

  it('keeps app search in the floating action panel across viewport changes', async () => {
    const page = await browser.newPage({ viewport: { width: 320, height: 800 }, hasTouch: true });
    try {
      await page.goto(origin + '/__platform-settings?os=ios&page=apps');
      await page.getByRole('tab', { name: /^Apps/ }).tap();
      const launcher = page.getByRole('button', { name: 'Expand quick actions', exact: true });
      const tools = page.locator('.m-dock .floating-actions-panel');
      const toggle = tools.locator('.m-toolbar-search-toggle');
      const input = tools.getByRole('searchbox');
      const viewChoices = tools.locator('.mr-ap-dock > .m-view-switch');
      expect(await page.getByRole('searchbox').count()).toBe(0);
      await launcher.tap();
      expect(await viewChoices.isVisible()).toBe(false);
      await tools.getByRole('button', { name: 'Search', exact: true }).tap();
      expect(await input.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await toggle.getAttribute('aria-label')).toBe('Close search');
      const assertSearchFits = async () => {
        expect(await input.evaluate(el => {
          const field = el.getBoundingClientRect();
          const panel = el.closest('.floating-actions-panel')!.getBoundingClientRect();
          return field.width > 0 && field.height > 0 && field.top >= panel.top && field.bottom <= panel.bottom
            && field.left >= panel.left && field.right <= panel.right;
        })).toBe(true);
      };
      await assertSearchFits();
      await input.fill('non-matching app');
      expect(await page.locator('.rc-app-card').count()).toBe(0);
      await page.setViewportSize({ width: 768, height: 500 });
      expect(await input.inputValue()).toBe('non-matching app');
      // Layout listens to orientation/ResizeObserver; wait for the control, not just viewport acknowledgement.
      await viewChoices.getByRole('button', { name: 'List', exact: true }).waitFor({ timeout: 2_500 });
      const viewButtons = await viewChoices.getByRole('button').evaluateAll(buttons => buttons.map(button => {
        const rect = button.getBoundingClientRect();
        const css = getComputedStyle(button);
        return { width: rect.width, height: rect.height,
          selected: button.getAttribute('aria-pressed'), background: css.backgroundColor };
      }));
      expect(viewButtons).toHaveLength(2);
      expect(viewButtons.every(button => button.width >= 44 && button.height >= 44)).toBe(true);
      expect(viewButtons.filter(button => button.selected === 'true')).toHaveLength(1);
      expect(viewButtons[0]!.background).not.toBe(viewButtons[1]!.background);
      await assertSearchFits();
      expect(await tools.locator('.m-toolbar-search-clear').count()).toBe(0);
      await toggle.tap();
      await page.locator('.rc-app-card').waitFor();
      expect(await input.count()).toBe(0);
      await toggle.tap();
      expect(await input.inputValue()).toBe('');
      await input.press('Escape');
      expect(await input.count()).toBe(0);
      expect(await toggle.evaluate(el => el === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  }, 10_000);

  it('iOS app cards and rows share the platform explanation and keep it available in the policy dialog', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    page.on('pageerror', error => { if (pageErrors.length < 12) pageErrors.push(error.message); });
    page.on('console', message => {
      if (message.type() === 'error' && pageErrors.length < 12) pageErrors.push(message.text());
    });
    let stage = 'navigate to the iOS apps fixture';
    const at = (next: string): void => { stage = next; };
    page.setDefaultTimeout(5_000);
    page.setDefaultNavigationTimeout(10_000);
    try {
      await page.goto(origin + '/__platform-settings?os=ios&page=apps');
      at('select the Apps tab (its accessible name also includes the app count)');
      const tabs = page.getByRole('tablist', { name: 'Routing', exact: true });
      const appsTab = tabs.getByRole('tab').filter({ has: page.getByText('Apps', { exact: true }) });
      await appsTab.waitFor();
      expect(await appsTab.count()).toBe(1);
      expect(await appsTab.locator('.mr-cnt').textContent()).toBe('1');
      expect(await appsTab.getAttribute('aria-selected')).toBe('false');
      await appsTab.click();
      at('render the YouTube app card after selecting Apps');
      const card = page.locator('.rc-app-card').filter({ hasText: 'YouTube' });
      await card.waitFor();
      expect(await appsTab.getAttribute('aria-selected')).toBe('true');
      expect(await card.count()).toBe(1);
      at('read the YouTube card and the single overview help');
      expect(await card.locator('.mr-row-title').textContent()).toBe('YouTube');
      const overviewHelp = page.locator('.rc-app-overview').getByRole('button', { name: 'Matching Details', exact: true });
      expect(await overviewHelp.count()).toBe(1);
      const matching = 'Domain / IP only · resource required';
      expect(await card.locator('.rc-app-match').count()).toBe(0);
      expect(await page.getByText(matching, { exact: true }).count()).toBe(0);
      at('open the shared iOS matching help');
      await overviewHelp.click();
      const help = page.locator('.m-info-layer');
      await help.waitFor();
      expect(await help.textContent()).toContain('iOS');
      expect(await help.textContent()).not.toContain('A built-in preset with a package name can be excluded');
      await page.keyboard.press('Escape');
      at('open the YouTube policy control');
      await card.getByRole('button', { name: 'YouTube · Policy', exact: true }).click();
      at('render the YouTube policy dialog');
      const policies = page.getByRole('dialog', { name: 'YouTube', exact: true });
      await policies.waitFor();
      for (const name of ['Follow Global', 'Direct', 'Block']) {
        at('read policy option ' + name);
        expect(await policies.getByRole('option', { name, exact: true }).count()).toBe(1);
      }
      at('verify the fixture Direct policy is selected');
      expect(await policies.getByRole('option', { name: 'Direct', exact: true }).getAttribute('aria-selected')).toBe('true');
      at('open matching help from inside the policy dialog');
      expect(await policies.getByText(matching, { exact: true }).count()).toBe(1);
      await policies.getByRole('button', { name: 'Matching Details', exact: true }).click();
      await help.waitFor();
      expect(await help.textContent()).toContain('iOS');
      await page.keyboard.press('Escape');
      await help.waitFor({ state: 'detached' });
      expect(await policies.isVisible()).toBe(true);
      const close = policies.getByRole('button', { name: 'Close', exact: true });
      expect(await close.getAttribute('data-ios-page-layer')).toBeTruthy();
      await close.click();
      await policies.waitFor({ state: 'detached' });
      expect(await card.getByRole('button', { name: 'YouTube · Policy', exact: true }).innerText()).toBe('Direct');

      at('switch to the list and verify the shared summary and row action');
      await page.getByRole('button', { name: 'Expand quick actions', exact: true }).click();
      await page.locator('.m-dock .floating-actions-panel').getByRole('button', { name: 'List', exact: true }).click();
      await page.getByRole('button', { name: 'Collapse quick actions', exact: true }).click();
      const row = page.locator('.rc-app-list-row').filter({ hasText: 'YouTube' });
      await row.waitFor();
      expect(await row.locator('.rc-app-match').count()).toBe(0);
      expect(await overviewHelp.count()).toBe(1);
      await row.getByRole('button', { name: 'YouTube · Policy', exact: true }).click();
      await policies.waitFor();
      expect(await policies.getByText(matching, { exact: true }).count()).toBe(1);
      await close.click();
    } catch (error) {
      const snapshot = await page.locator('body').evaluate(body => ({
        platform: document.documentElement.dataset.mobileOs,
        fixture: (window as any).__platformSettings?.inspectApps?.(),
        html: body.innerHTML.slice(0, 16_000),
      }), undefined, { timeout: 250 }).catch(snapshotError => ({ error: String(snapshotError) }));
      const reason = error instanceof Error ? error.stack ?? error.message : String(error);
      throw new Error('iOS app rows failed at: ' + stage + '\n' + reason
        + '\nPage errors: ' + JSON.stringify(pageErrors) + '\nDOM/fixture: ' + JSON.stringify(snapshot));
    } finally { await page.close(); }
  }, 20_000);
});
