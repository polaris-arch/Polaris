import path from 'node:path';
import { chromium, type Browser, type Locator, type Page } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { LogRow } from '@/components/screens/logs/logs-buffer';
import en from '@/i18n/locales/en-US.json';
import { LOG_PAGE_SIZE } from './view-model';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { MobileConnectionsScreen } from '/src/mobile/connections/MobileConnectionsScreen';
import { MobileShell } from '/src/mobile/MobileShell';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { installAndroidFoldLayout } from '/src/mobile/ios-layout';
import { installMobileVisibleViewport } from '/src/mobile/visible-viewport';
import { api } from '/src/ipc/api-client';
import { useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import i18n, { i18nReady, syncLanguageChoice } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
import '/src/mobile/connections/connections-redesign.css';
await i18nReady; await i18n.changeLanguage('en-US');
const iosActions = location.search === '?ios-actions';
if (location.search === '?android') {
  document.documentElement.dataset.mobileOs = 'android';
  installAndroidFoldLayout();
  installMobileVisibleViewport(window, document.documentElement);
} else if (location.search === '?ios' || iosActions) {
  document.documentElement.dataset.mobileOs = 'ios';
  document.documentElement.dataset.mobileNavigationRail = 'left';
}
const state = window.__mobileLogRecovery = { listeners: [], reads: [], searches: [], unsubscribed: [], diagnosticWrites: [],
  immediateReady: false, immediateReconnectRows: null, levelWrites: [], stagedLevels: [], exports: [], copiedLogs: [], clears: 0,
  ruleWrites: [], ruleCreates: [] };
if (iosActions) {
  window.__polarisIosViewport = { sequence: 1, documentId: crypto.randomUUID(), value: {
    width: 678, height: 466, isPad: false, reservedRegions: [], verticalBarSide: 'left',
    verticalBarLayout: { frame: { x: 0, y: 52, width: 80, height: 414 } },
  } };
  api.app.setTabNavigation = async ({ pageAction }) => {
    state.pageAction = pageAction;
    return { managed: true };
  };
}
state.setLanguage = syncLanguageChoice;
state.language = () => i18n.resolvedLanguage;
Object.defineProperty(navigator, 'clipboard', {value: {writeText: async text => {state.copiedLogs.push(text);}}});
api.logs.onReceivedBatchReady = callback => new Promise((resolve, reject) => {
  const listener = { callback, off: 0, resolve: () => resolve(() => listener.off++), reject };
  state.listeners.push(listener);
  if (state.immediateReady) listener.resolve();
});
api.logs.get = id => new Promise((resolve, reject) => {
  state.reads.push({ id, resolve, reject });
  if (state.immediateReconnectRows !== null) resolve(state.immediateReconnectRows);
});
api.logs.search = (query, level, source) => new Promise((resolve, reject) => state.searches.push({ query, level, source, resolve, reject }));
api.logs.unsubscribe = async id => { state.unsubscribed.push(id); };
api.logs.diagnosticState = async () => false;
api.logs.clear = async () => { state.clears++; return 10_000; };
api.logs.export = async () => { state.exports.push('logs'); return { success: false, error: 'cancelled' }; };
api.diagnostic.export = async () => { state.exports.push('report'); return { success: false, error: 'cancelled' }; };
state.levelMode = enabled => useStagedConfigStore.setState({ enabled, submit: async entry => {
  if (entry.id !== 'setting:logLevel') throw new Error('Unexpected staged fixture edit');
  state.stagedLevels.push(entry.nextValue); return 'manual';
} });
state.privacy = privacyMode => useAppStore.setState({ privacyMode });
useAppStore.setState({ saveConfig: patch => new Promise(resolve => state.levelWrites.push({
  patch, resolve: () => { useAppStore.setState({ config: { ...useAppStore.getState().config, ...patch } }); resolve(); }
})) });
api.logs.setDiagnostic = enabled => new Promise(resolve => state.diagnosticWrites.push({ enabled, resolve }));
api.logs.runtimeLevel = async () => ({ level: null, reason: 'notRunning' });
api.logs.legacyInfo = async () => ({ exists: false, bytes: 0, path: '' });
api.proxy.onLifecycle = () => () => {};
api.stats.onConnectionsAggregate = callback => {
  state.aggregate = callback;
  return () => { state.aggregate = null; };
};
state.status = proxyStatus => useAppStore.setState({ proxyStatus });
api.stats.onConnectionsDetail = callback => {
  state.detail = callback;
  return () => { state.detail = null; };
};
api.stats.onConnectionsClosed = callback => {
  state.closed = callback;
  return () => { state.closed = null; };
};
api.stats.subscribe = async () => {};
api.stats.unsubscribe = async () => {};
const syntheticRules = [
  { id: 'fixture-rule', type: 'domain', values: ['existing.test'], remarks: 'Existing fixture rule', enabled: true, action: 'direct' },
  { id: 'fixture-create-condition', type: 'ipCidr', values: ['192.0.2.1'], remarks: 'Rule needing a condition', enabled: true, action: 'direct' },
  { id: 'fixture-blocked', type: 'ipCidr', values: ['198.51.100.1'], remarks: 'Blocked rule', enabled: true, action: 'direct', combineMode: 'and',
    conditions: [{ type: 'ipCidr', values: ['198.51.100.1'] }, { type: 'port', values: ['443'] }] },
];
useAppStore.setState({ config: { logLevel: 'info', servers: [], subscriptions: [], dnsRules: [], trafficRules: syntheticRules }, privacyMode: false });
const publishRule = next => {
  const app = useAppStore.getState();
  useAppStore.setState({config:{...app.config,trafficRules:app.rules.map(item=>item.id===next.id?next:item)}});
};
api.rules.update = (next, plane, expected) => new Promise((resolve,reject)=>state.ruleWrites.push({
  next,plane,expected, finish: outcome => {
    if (outcome === 'rejected') { reject(new Error('Fixture refused write')); return; }
    if (outcome !== 'without-readback') publishRule(next);
    resolve();
  },
}));
api.rules.add = async (rule, plane) => {
  const created = { ...rule, id: 'fixture-new-rule' };
  state.ruleCreates.push({ rule, plane });
  const app = useAppStore.getState();
  useAppStore.setState({config:{...app.config,trafficRules:[...app.rules,created]}});
  return created;
};
state.approveFixtureRule = id => {
  const staged = useStagedConfigStore.getState();
  const entry = staged.entries.find(item => item.nextValue?.id === id);
  if (entry) {
    publishRule(entry.nextValue);
    useStagedConfigStore.setState({ entries: staged.entries.filter(item => item !== entry) });
  }
};
state.ruleMode = enabled => useStagedConfigStore.setState({ enabled, submit: entry=>new Promise(resolve=>state.ruleWrites.push({
  ...entry, finish: outcome => {
    if (outcome === 'manual') useStagedConfigStore.setState({ entries: [entry] });
    if (outcome === 'automatic') publishRule(entry.nextValue);
    resolve(outcome);
  },
})) });
state.seedRemoval = () => {
  const host = 'connection.test';
  const a = {id:'direct-remove',type:'domain',values:[host,'keep.example.test'],remarks:'Direct removal fixture',enabled:true,action:'direct'};
  const single = {id:'single-remove',type:'domain',values:[host],remarks:'Last value fixture',enabled:true,action:'direct'};
  const repeated = {id:'multiple-remove',type:'domain',values:[host,'keep.example.test'],remarks:'Multiple matches fixture',
    enabled:true,action:'direct',conditions:[{type:'domain',values:[host,'keep.example.test']},{type:'domain',values:[host,'another.test']}]};
  const ipv4 = {id:'remove-ip',type:'ipCidr',values:['203.0.113.21/32','203.0.113.0/24'],remarks:'Host IP fixture',enabled:true,action:'direct'};
  const app = useAppStore.getState();
  useAppStore.setState({config:{...app.config,trafficRules:[a,single,repeated,ipv4]}});
};
state.publishRule = publishRule;
useAppStore.setState({loadConfig:async()=>{}});
function App() {
  const [visible, setVisible] = useState(true);
  state.hide = () => setVisible(false); state.show = () => setVisible(true);
  return visible ? <>
    <MobileShell active="connections" onSelect={() => {}} uiTheme={iosActions ? 'system' : undefined} toastHost={<MobileToaster />}>
      <MobileConnectionsScreen />
    </MobileShell>
    <MobileFormHost />
  </> : <p>Fixture hidden</p>;
}
createRoot(document.getElementById('root')).render(<App />);
`;

let server: ViteDevServer;
let browser: Browser;
let origin: string;
const row = (id: number, message: string): LogRow => ({ _id: id, message, timestamp: '2026-11-02T00:00:00Z', level: 'info', source: 'app' });

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile log ownership and read recovery', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'mobile-log-recovery-fixture',
      resolveId(id) { if (id === '/mobile-log-recovery-fixture.tsx') return id; },
      load(id) { if (id === '/mobile-log-recovery-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__mobile-log-recovery', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__mobile-log-recovery',
          '<html lang="en-US"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/mobile-log-recovery-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (!address || typeof address !== 'object') throw new Error('Vite did not bind');
    origin = 'http://127.0.0.1:' + address.port;
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  async function fixture(platform?: 'android' | 'ios'): Promise<Page> {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
    await page.goto(origin + '/__mobile-log-recovery' + (platform ? '?' + platform : ''));
    await page.getByRole('tab', { name: 'Logs', exact: true }).click();
    await page.waitForFunction(() => (window as any).__mobileLogRecovery.listeners.length === 1);
    return page;
  }
  async function ready(page: Page, index: number, readIndex = index): Promise<void> {
    await page.waitForFunction(index => (window as any).__mobileLogRecovery.listeners.length > index, index);
    await page.evaluate(index => (window as any).__mobileLogRecovery.listeners[index].resolve(), index);
    await page.waitForFunction(index => (window as any).__mobileLogRecovery.reads.length > index, readIndex);
  }
  async function hydrate(page: Page, index: number, rows: LogRow[]): Promise<void> {
    await ready(page, index);
    await page.evaluate(({ index, rows }) => (window as any).__mobileLogRecovery.reads[index].resolve(rows), { index, rows });
    await page.locator('.mc-live').waitFor();
  }

  async function openLogOperations(page: Page): Promise<void> {
    const dock = page.locator('.m-dock .floating-actions-panel');
    const launcher = page.locator('.m-dock .floating-actions-trigger');
    if (await launcher.getAttribute('aria-expanded') !== 'true') await launcher.click();
    await dock.getByRole('button', { name: en.mobileConnections.actions, exact: true }).click();
    await page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true }).waitFor();
  }

  async function openSearch(page: Page): Promise<void> {
    const collapsedDock = page.locator('.m-dock .floating-actions-trigger[aria-expanded="false"]');
    const toggle = page.locator('.m-toolbar-search-toggle');
    if (await collapsedDock.isVisible()) await collapsedDock.click();
    expect(await toggle.getAttribute('aria-expanded')).toBe('false');
    const field = page.getByRole('searchbox');
    expect(await field.count()).toBe(0);
    await toggle.click();
    await field.waitFor();
    expect(await field.count()).toBe(1);
    expect(await field.evaluate(el => el === document.activeElement)).toBe(true);
  }

  it.each(['ios', 'android'] as const)('shows mobile connection details and sorting without a process on %s', async (platform) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?' + platform);
      for (const [tab, feed] of [['Active', 'detail'], ['Ended', 'closed']] as const) {
        await page.getByRole('tab', { name: tab, exact: true }).click();
        await page.waitForFunction(feed => !!(window as any).__mobileLogRecovery[feed], feed);
        await page.evaluate(feed => {
          const at = Date.now();
          const entry = { id: 'owner-test-' + feed, chains: ['direct'], rule: 'direct',
            metadata: { host: 'connection.test' } };
          (window as any).__mobileLogRecovery[feed]({ reset: true, generation: 1, sequence: 1, at,
            connections: feed === 'detail' ? [entry] : [{ entry, closedAt: at * 1e6 }] });
        }, feed);
        await page.locator('.mc-row-main').click();
        const detail = page.locator('[data-conn-detail]');
        await detail.waitFor();
        expect(await detail.getByText('connection.test', { exact: true }).isVisible()).toBe(true);
        expect(await detail.getByText(en.connections.colProcess, { exact: true }).count()).toBe(0);
        await page.locator('.mc-row-main').click();
        await detail.waitFor({ state: 'detached' });
        const launcher = page.locator('.m-dock .floating-actions-trigger');
        const dock = page.locator('.m-dock .floating-actions-panel');
        const legacyMenu = page.getByRole('dialog', { name: en.mobileConnections.more, exact: true });
        if (platform === 'android') {
          expect(await page.locator('.mc-head [data-ios-page-action="more"]').count()).toBe(0);
          await launcher.click();
          await dock.getByRole('button', { name: en.mobileConnections.sort, exact: true }).click();
        } else {
          await page.locator('.mc-head [data-ios-page-action="more"]').click();
          await legacyMenu.getByRole('button', { name: /^Sort/ }).click();
        }
        const sorting = page.getByRole('dialog', { name: en.mobileConnections.sort, exact: true });
        await sorting.waitFor();
        expect(await sorting.getByRole('button', { name: en.connections.colProcess, exact: true }).count()).toBe(0);
        if (platform === 'android') {
          expect(await sorting.getByRole('button', { name: en.mobileActions.back, exact: true }).count()).toBe(0);
          expect(await dock.evaluate(el => el.hasAttribute('inert'))).toBe(true);
          await dock.waitFor({ state: 'hidden' });
        }
        await page.keyboard.press('Escape');
        await sorting.waitFor({ state: 'detached' });
        if (platform === 'android') {
          await dock.waitFor();
          await launcher.press('Escape');
          await dock.waitFor({ state: 'hidden' });
        } else {
          await legacyMenu.waitFor();
          await page.keyboard.press('Escape');
          await legacyMenu.waitFor({ state: 'detached' });
        }
      }
    } finally { await page.close(); }
  }, 18_000);

  it.each(['no-preference', 'reduce'] as const)('returns each Android action-sheet X to the same dock opener (%s)', async (reducedMotion) => {
    const page = await browser.newPage({ viewport: { width: 536, height: 792 }, hasTouch: true, reducedMotion });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?android');
      const launcher = page.locator('.m-dock .floating-actions-trigger');
      const dock = page.locator('.m-dock .floating-actions-panel');
      const opener = dock.getByRole('button', { name: en.mobileConnections.actions, exact: true });
      for (const tab of ['Active', 'Ended', 'Logs'] as const) {
        await page.getByRole('tab', { name: tab, exact: true }).tap();
        await launcher.tap();
        if (tab === 'Logs') {
          const tiles = dock.locator('.mc-dock-actions > button');
          expect(await tiles.count()).toBe(2);
          await expect.poll(() => tiles.evaluateAll(([first, second]) => {
            const top = first.getBoundingClientRect();
            const bottom = second.getBoundingClientRect();
            return top.width > 0 && top.left === bottom.left && top.width === bottom.width && top.bottom <= bottom.top;
          })).toBe(true);
        }
        const original = await opener.elementHandle();
        await opener.tap();
        const sheet = page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true });
        await sheet.waitFor();
        await dock.waitFor({state: 'hidden'});
        expect(await dock.getAttribute('inert')).not.toBeNull();
        const close = sheet.locator('[data-mobile-close]').and(sheet.getByRole('button', { name: en.common.cancel, exact: true }));
        await close.tap();
        await sheet.waitFor({state: 'detached'});
        await dock.waitFor();
        await opener.and(page.locator(':focus')).waitFor({timeout: 750});
        expect(await opener.evaluate((button, original) => button === original, original)).toBe(true);
        await page.keyboard.press('Enter');
        await sheet.waitFor();
        await page.keyboard.press('Escape');
        await sheet.waitFor({state: 'detached'});
        await opener.and(page.locator(':focus')).waitFor({timeout: 750});
        await launcher.press('Escape');
        await dock.waitFor({state: 'hidden'});
      }
    } finally { await page.close(); }
  }, 22_000);

  it('opens each existing connections More sheet from the native button and leaves Overview clear', async () => {
    const page = await browser.newPage({ viewport: { width: 678, height: 466 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?ios-actions');
      const webMore = page.locator('.mc-head button[data-ios-page-action="more"]');
      const request = (kind: 'more' | 'close', after = '') => page.waitForFunction(({ kind, after }) => {
        const action = (window as any).__mobileLogRecovery.pageAction;
        return action && action.id !== after && action.items[0]?.kind === kind && action;
      }, { kind, after }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string, kind: 'more' | 'close') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      await page.getByRole('tab', { name: 'Overview', selected: true }).waitFor();
      expect(await webMore.count()).toBe(0);
      await page.getByRole('tab', { name: 'Active', exact: true }).click();
      let action = await request('more');
      expect(action.items.map((item: { kind: string }) => item.kind)).toEqual(['more']);
      expect(await webMore.isVisible()).toBe(true);
      expect(await present(action.id)).toBe(true);
      for (const [tab, menuItem] of [['Active', 'Pause'], ['Ended', 'Sort'], ['Logs', en.mobileConnections.logs.viewTab]]) {
        const frames = await page.getByRole('tab', { name: tab, exact: true }).evaluate(button => {
          const group = document.querySelector('.mc-head [data-ios-page-actions]')!;
          const state = () => ({
            id: (window as any).__mobileLogRecovery.pageAction?.id,
            hidden: group.getClientRects().length === 0,
          });
          (button as HTMLElement).click();
          return new Promise<ReturnType<typeof state>[]>(done => requestAnimationFrame(() => {
            const first = state();
            requestAnimationFrame(() => done([first, state()]));
          }));
        });
        expect(frames).toEqual(Array.from({ length: 2 }, () => ({ id: action.id, hidden: true })));
        await perform(action.id, 'more');
        const sheet = page.getByRole('dialog', {
          name: tab === 'Logs' ? en.mobileConnections.actions : 'More', exact: true,
        });
        const first = sheet.getByRole(tab === 'Logs' ? 'tab' : 'button', { name: menuItem });
        await first.waitFor();
        await expect.poll(() => sheet.locator('.mc-sheet').evaluate(el =>
          el.parentElement!.getBoundingClientRect().bottom - el.getBoundingClientRect().bottom)).toBeCloseTo(0, 0);
        // Current Duo modal closes are Web-owned; UIKit hands off only the
        // page's Operations entry and must not duplicate the in-card close.
        const close = sheet.getByRole('button', { name: 'Cancel', exact: true });
        expect(await close.isVisible()).toBe(true);
        if (tab === 'Logs') {
          await first.press('ArrowRight');
          await sheet.getByRole('tab', { name: en.logs.dock.diagnostics, selected: true }).waitFor();
          expect(await page.getByRole('dialog').count()).toBe(1);
          expect(await sheet.getByRole('button', { name: en.mobileActions.back, exact: true }).count()).toBe(0);
        }
        expect(await page.evaluate(() => (window as any).__mobileLogRecovery.pageAction?.items[0]?.kind)).not.toBe('close');
        await close.click();
        await sheet.waitFor({ state: 'detached' });
        action = await request('more');
        expect(await present(action.id)).toBe(true);
      }
      await page.getByRole('tab', { name: 'Overview', exact: true }).click();
      await page.waitForFunction(() => !(window as any).__mobileLogRecovery.pageAction);
      expect(await webMore.count()).toBe(0);
      expect(await present(action.id)).toBe(false);
      await perform(action.id, 'more');
      expect(await page.getByRole('dialog', { name: 'More', exact: true }).count()).toBe(0);
      await page.getByRole('tab', { name: 'Active', exact: true }).click();
      const next = await request('more');
      expect(await present(next.id)).toBe(true);
      await page.evaluate(() => window.dispatchEvent(new Event('polaris:ios-tab-navigation-unavailable')));
      await webMore.click();
      await page.getByRole('dialog', { name: 'More', exact: true }).getByRole('button', { name: 'Pause' }).waitFor();
    } finally { await page.close(); }
  }, 15_000);

  it.each(['Active', 'Ended'] as const)('keeps %s rule disclosure and Web Close independent of native row Collapse', async (segment) => {
    const page = await browser.newPage({ viewport: { width: 678, height: 466 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?ios-actions');
      await page.getByRole('tab', { name: segment, exact: true }).click();
      const feed = segment === 'Active' ? 'detail' : 'closed';
      await page.waitForFunction(feed => !!(window as any).__mobileLogRecovery[feed], feed);
      await page.evaluate(feed => {
        const at = Date.now();
        const entry = { id: 'fixture-row', chains: ['direct'], rule: 'direct', metadata: { host: 'connection.test' } };
        (window as any).__mobileLogRecovery[feed]({ reset: true, generation: 1, sequence: 1, at,
          connections: feed === 'detail' ? [entry] : [{ entry, closedAt: at * 1e6 }] });
      }, feed);

      const menu = page.getByRole('button', { name: en.mobileConnections.rowMore, exact: true });
      const row = page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true });
      const disclosure = row.getByRole('button', { name: en.mobileConnections.addRule, exact: true });
      const webClose = row.getByRole('button', { name: en.common.cancel, exact: true });
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const performCollapse = (id: string) => page.evaluate(
        id => window.__polarisIosPageAction?.perform(id, 'collapse'), id,
      );
      const noNativeAction = () => page.waitForFunction(() => !(window as any).__mobileLogRecovery.pageAction);
      let previous = '';
      const presentCollapse = async (): Promise<string> => {
        const handle = await page.waitForFunction(previous => {
          const action = (window as any).__mobileLogRecovery.pageAction;
          return action?.id !== previous && action?.items.map((item: { kind: string }) => item.kind).join() === 'collapse' && action.id;
        }, previous);
        previous = await handle.jsonValue();
        expect(await present(previous)).toBe(true);
        return previous;
      };

      const summary = page.locator('.mc-row-main');
      const details = page.locator('[data-conn-detail]');
      await summary.click();
      const collapse = await presentCollapse();
      expect(await page.locator('.mc-row-x:visible').count()).toBe(segment === 'Active' ? 1 : 0);
      await menu.click();
      await webClose.waitFor();
      await noNativeAction();
      expect(await webClose.count()).toBe(1);
      expect(await present(collapse)).toBe(false);
      await performCollapse(collapse);
      expect(await row.isVisible()).toBe(true);
      expect(await row.getByRole('tablist').count()).toBe(0); // Only one valid subject.
      expect(await row.locator('.mc-conn-value').textContent()).toBe('connection.test');
      await disclosure.click();
      const picker = row.getByRole('group', { name: en.rules.pickTitle, exact: true }).first();
      const candidate = picker.getByRole('button', { name: en.common.add + ' Existing fixture rule', exact: true });
      await candidate.waitFor();
      expect(await page.getByRole('dialog').count()).toBe(1);
      expect(await row.locator('.mc-conn-target-picked').count()).toBe(0);
      if (segment === 'Active') {
        await candidate.press('Escape');
        await picker.waitFor({ state: 'detached' });
        expect(await disclosure.evaluate(el => el === document.activeElement)).toBe(true);
      } else {
        await picker.getByText('Existing fixture rule', { exact: true }).click();
        expect(await picker.isVisible()).toBe(true);
        expect(await page.evaluate(() => (window as any).__mobileLogRecovery.ruleWrites.length)).toBe(0);
      }
      await webClose.click();
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await details.waitFor();
      await performCollapse(await presentCollapse());
      await details.waitFor({ state: 'detached' });
      await summary.waitFor();
      await summary.click();
      const beforeChange = await presentCollapse();

      if (segment === 'Ended') {
        await page.setViewportSize({ width: 700, height: 850 });
        await page.evaluate(() => {
          const frame = window.__polarisIosViewport!;
          frame.value = { width: 700, height: 850, verticalBarSide: 'unspecified', isPad: false, reservedRegions: [],
            horizontalSizeClass: 'regular', verticalSizeClass: 'regular' };
          delete document.documentElement.dataset.mobileNavigationRail;
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        });
        const inlineCollapse = page.getByRole('button', { name: en.mobileConnections.collapseDetails });
        await inlineCollapse.waitFor();
        expect(await present(beforeChange)).toBe(false);
        await performCollapse(beforeChange);
        expect(await details.isVisible()).toBe(true);
        await inlineCollapse.click();
        await details.waitFor({ state: 'detached' });
        await menu.click();
        await webClose.waitFor();
        await noNativeAction();
        await webClose.click();
        await row.waitFor({ state: 'detached' });
        await page.getByRole('tab', { name: 'Overview', exact: true }).click();
        await page.waitForFunction(() => !(window as any).__mobileLogRecovery.pageAction);
      } else {
        await page.evaluate(() => (window as any).__mobileLogRecovery.detail({ reset: false, generation: 1, sequence: 2,
          at: Date.now(), connections: [], removedIds: ['fixture-row'] }));
        await summary.waitFor({ state: 'detached' });
        await page.waitForFunction(() => (window as any).__mobileLogRecovery.pageAction?.items[0]?.kind === 'more');
        expect(await present(beforeChange)).toBe(false);
        await performCollapse(beforeChange);
      }
    } finally { await page.close(); }
  }, 15_000);


  it.each([
    { segment: 'Active', outcome: 'cancel' },
    { segment: 'Ended', outcome: 'save' },
    { segment: 'Active', outcome: 'row-ended' },
    { segment: 'Ended', outcome: 'stage' },
  ] as const)('opens the shared New Rule form in place on $segment ($outcome)', async ({ segment, outcome }) => {
    const page = await browser.newPage({ viewport: outcome === 'stage' ? { width: 844, height: 390 } : { width: 390, height: 760 }, hasTouch: true });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?android');
      const startUrl = page.url();
      const tab = page.getByRole('tab', { name: segment, exact: true });
      await tab.click();
      await page.evaluate(enabled => (window as any).__mobileLogRecovery.ruleMode(enabled), outcome === 'stage');
      const feed = segment === 'Active' ? 'detail' : 'closed';
      await page.waitForFunction(feed => !!(window as any).__mobileLogRecovery[feed], feed);
      await page.evaluate(feed => {
        const at = Date.now();
        const entries = Array.from({ length: 20 }, (_, index) => ({
          id: 'return-row-' + index, chains: ['direct'], rule: 'direct',
          metadata: { host: 'connection-' + String(index).padStart(2, '0') + '.test' },
        }));
        (window as any).__mobileLogRecovery[feed]({ reset: true, generation: 1, sequence: 1, at,
          connections: feed === 'detail' ? entries : entries.map(entry => ({ entry, closedAt: at * 1e6 })) });
      }, feed);
      const dockButton = page.locator('.m-dock .floating-actions-trigger');
      const dock = page.locator('.m-dock .floating-actions-panel');
      await dockButton.click();
      await dock.getByRole('button', { name: en.mobileConnections.sort, exact: true }).click();
      const sorting = page.getByRole('dialog', { name: en.mobileConnections.sort, exact: true });
      await sorting.getByRole('button', { name: en.connections.colHost, exact: true }).click();
      const sort = page.locator('[data-sort-active]');
      await sort.waitFor();
      const sortBefore = await sort.textContent();
      await openSearch(page);
      const search = page.getByRole('searchbox');
      await search.fill('connection-');
      const region = page.locator('.m-scroll');
      const launcher = page.locator('[data-conn-row="return-row-10"] .mc-row-more');
      const rowHandle = await launcher.elementHandle();
      await launcher.tap();
      const actions = page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true });
      await actions.getByRole('button', { name: en.mobileConnections.addRule, exact: true }).click();
      const before = await region.evaluate(el => el.scrollTop);
      expect(before).toBeGreaterThan(0);
      await actions.getByRole('button', { name: en.rules.addNew, exact: true }).click();
      const form = page.getByRole('dialog', { name: en.rules.newTitle, exact: true });
      await form.getByRole('textbox', { name: en.rules.name, exact: true }).waitFor();
      expect(await form.locator('#mrf-name').inputValue()).toBe('connection-10.test');
      expect(await form.locator('textarea').inputValue()).toBe('connection-10.test');
      expect(await actions.count()).toBe(0);
      await dock.waitFor({ state: 'hidden' });
      expect(await page.getByRole('searchbox').count()).toBe(0);
      expect(await tab.getAttribute('aria-selected')).toBe('true');
      expect(page.url()).toBe(startUrl);
      if (outcome === 'row-ended') {
        await page.evaluate(() => {
          const at = Date.now();
          const entry = { id: 'return-remaining', chains: ['direct'], rule: 'direct', metadata: { host: 'connection-remaining.test' } };
          (window as any).__mobileLogRecovery.detail({ reset: true, generation: 2, sequence: 1, at, connections: [entry] });
        });
        await launcher.waitFor({ state: 'detached' });
      }
      await form.getByRole('button', { name: outcome === 'save' || outcome === 'stage' ? en.common.save : en.common.cancel, exact: true }).click();
      if (outcome === 'stage') {
        await page.waitForFunction(() => (window as any).__mobileLogRecovery.ruleWrites.length === 1);
        expect(await form.isVisible()).toBe(true);
        const request = await page.evaluate(() => (window as any).__mobileLogRecovery.ruleWrites[0]);
        expect(request).toMatchObject({ entityPath: ['trafficRules', request.nextValue.id],
          nextValue: { type: 'domain', values: ['connection-10.test'] } });
        await page.evaluate(() => (window as any).__mobileLogRecovery.ruleWrites[0].finish('manual'));
      }
      await form.waitFor({ state: 'detached' });
      const expectedFocus = outcome === 'row-ended' ? tab : launcher;
      await expect.poll(() => expectedFocus.evaluate(el => el === el.ownerDocument.activeElement)).toBe(true);
      expect(await actions.count()).toBe(0);
      expect(await tab.getAttribute('aria-selected')).toBe('true');
      expect(await sort.textContent()).toBe(sortBefore);
      expect(await search.inputValue()).toBe('connection-');
      expect(page.url()).toBe(startUrl);
      if (outcome !== 'row-ended') {
        expect(await launcher.evaluate((el, handle) => el === handle, rowHandle)).toBe(true);
        expect(await region.evaluate(el => el.scrollTop)).toBe(before);
      }
      const requests = await page.evaluate(() => (window as any).__mobileLogRecovery.ruleCreates);
      if (outcome === 'save') {
        expect(requests).toHaveLength(1);
        expect(requests[0]).toMatchObject({
          plane: 'route',
          rule: { type: 'domain', values: ['connection-10.test'], remarks: 'connection-10.test' },
        });
      } else expect(requests).toEqual([]);
    } finally { await page.close(); }
  }, 20_000);

  it('reveals the focused Domain tab below the sticky title in a short Android window', async () => {
    const page = await browser.newPage({ viewport: { width: 620, height: 308 }, hasTouch: true });
    try {
      await page.goto(origin + '/__mobile-log-recovery?android');
      await page.getByRole('tab', { name: 'Active', exact: true }).click();
      await page.waitForFunction(() => !!(window as any).__mobileLogRecovery.detail);
      await page.evaluate(() => {
        const state = (window as any).__mobileLogRecovery;
        state.seedRemoval();
        state.detail({ reset: true, generation: 1, sequence: 1, at: Date.now(), connections: [{
          id: 'short-window', chains: ['direct'], rule: 'direct',
          metadata: { host: 'connection.test', destinationIP: '203.0.113.21' },
        }] });
      });
      const opener = page.getByRole('button', { name: en.mobileConnections.rowMore, exact: true });
      await opener.press('Enter');
      const panel = page.locator('.mc-sheet:has(.mc-conn-actions)');
      const domain = panel.getByRole('tab', { selected: true });
      await panel.locator('button.danger').focus();
      expect(await panel.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
      await page.keyboard.press('Tab');
      await page.keyboard.press('Tab');
      const target = await domain.elementHandle();
      await page.waitForFunction(el => {
        const rect = el!.getBoundingClientRect();
        return document.activeElement === el &&
          el!.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
      }, target);
      await page.keyboard.press('Escape');
      await panel.waitFor({ state: 'detached' });
      expect(await opener.evaluate(el => el === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  });

  it.each([
    { segment: 'Active', result: 'direct' },
    { segment: 'Ended', result: 'manual' },
    { segment: 'Ended', result: 'automatic' },
  ] as const)('removes an exact condition directly from $segment ($result)', async ({segment,result}) => {
    const page = await browser.newPage({viewport:result==='manual'?{width:844,height:390}:{width:390,height:760},hasTouch:true});
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin+'/__mobile-log-recovery?android');
      await page.getByRole('tab',{name:segment,exact:true}).click();
      const feed=segment==='Active'?'detail':'closed';
      await page.waitForFunction(feed=>!!(window as any).__mobileLogRecovery[feed],feed);
      await page.evaluate(({feed,result})=>{
        const at=Date.now();
        const state=(window as any).__mobileLogRecovery;
        state.seedRemoval();
        state.ruleMode(result!=='direct');
        const entry={id:'remove-inline-fixture',chains:['direct'],rule:'direct',
          metadata:{host:'connection.test',destinationIP:'203.0.113.21'}};
        state[feed]({reset:true,generation:1,sequence:1,at,
          connections:feed==='detail'?[entry]:[{entry,closedAt:at*1e6}]});
      },{feed,result});
      await page.getByRole('button',{name:en.mobileConnections.rowMore,exact:true}).tap();
      const sheet=page.getByRole('dialog',{name:en.mobileConnections.actions,exact:true});
      const remove=sheet.getByRole('button',{name:en.rules.removeFromRule,exact:true});
      const add=sheet.getByRole('button',{name:en.mobileConnections.addRule,exact:true});
      await remove.click();
      const target=sheet.locator('[data-conn-remove-row="remove:direct-remove"]');
      const single=sheet.locator('[data-conn-remove-row="remove:single-remove"]');
      const multiple=sheet.locator('[data-conn-remove-row="remove:multiple-remove"]');
      const action=target.getByRole('button',{name:en.rules.removeValueAction+' Direct removal fixture',exact:true});
      expect(await target.textContent()).toBe('Direct removal fixture'+en.rules.removeValueAction);
      expect(await target.locator('.mc-sheet-item-sub').count()).toBe(0);
      expect(await single.getByRole('button',{name:en.rules.editTitle+' Last value fixture',exact:true}).count()).toBe(1);
      expect(await multiple.getByRole('button',{name:en.rules.editTitle+' Multiple matches fixture',exact:true}).count()).toBe(1);
      expect(await multiple.locator('.mc-sheet-item-sub').count()).toBe(1);
      expect(await multiple.getByRole('button',{name:/^Remove/}).count()).toBe(0);
      expect(await sheet.getByText(/Condition [0-9]+/).count()).toBe(0);
      expect(await target.evaluate(el=>el.getBoundingClientRect().right-el.querySelector('button')!.getBoundingClientRect().right)).toBeLessThan(14);
      await target.getByText('Direct removal fixture',{exact:true}).click();
      expect(await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites.length)).toBe(0);
      await action.press('Enter');
      await page.waitForFunction(()=> (window as any).__mobileLogRecovery.ruleWrites.length===1);
      await expect.poll(()=>action.isDisabled()).toBe(true);
      expect(await action.getAttribute('aria-busy')).toBe('true');
      expect(await remove.getAttribute('aria-expanded')).toBe('true');
      const request=await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[0]);
      if(result==='direct'){
        expect(request).toMatchObject({plane:'route',expected:{values:['connection.test','keep.example.test']},next:{values:['keep.example.test']}});
        await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[0].finish('rejected'));
        await sheet.getByRole('alert').getByText(en.rules.removeFromRuleFail,{exact:true}).waitFor();
        await expect.poll(()=>action.evaluate(el=>el===document.activeElement)).toBe(true);
        await action.click();
        await page.waitForFunction(()=> (window as any).__mobileLogRecovery.ruleWrites.length===2);
        await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[1].finish('without-readback'));
        await target.waitFor({state:'detached'});
        await add.click();
        const stale=sheet.locator('[data-conn-add-row="direct-remove#0"]');
        expect(await stale.count()).toBe(0);
        await page.evaluate(()=> {const state=(window as any).__mobileLogRecovery;state.publishRule(state.ruleWrites[1].next);});
        await stale.getByRole('button',{name:en.common.add+' Direct removal fixture',exact:true}).waitFor();
      } else {
        expect(request).toMatchObject({entityPath:['trafficRules','direct-remove'],nextValue:{values:['keep.example.test']}});
        await page.evaluate(result=> (window as any).__mobileLogRecovery.ruleWrites[0].finish(result),result);
        if(result==='manual'){
          await target.getByText(en.home.stagedOnlyBadge,{exact:true}).waitFor();
          expect(await target.getByRole('button').count()).toBe(0);
          expect(await sheet.getByText(en.rules.removeFromRuleDone,{exact:true}).count()).toBe(0);
        }else await target.waitFor({state:'detached'});
        await add.click();
        const addRow=sheet.locator('[data-conn-add-row="direct-remove#0"]');
        if(result==='manual'){
          await addRow.getByText(en.home.stagedOnlyBadge,{exact:true}).waitFor();
          expect(await addRow.getByRole('button').count()).toBe(0);
          await page.evaluate(()=> (window as any).__mobileLogRecovery.approveFixtureRule('direct-remove'));
        }
        await addRow.getByRole('button',{name:en.common.add+' Direct removal fixture',exact:true}).waitFor();
      }
      expect(await sheet.locator('[data-conn-remove-action]').count()).toBe(0);
      expect(await sheet.locator('.mc-conn-target-picked').count()).toBe(0);
    } finally { await page.close(); }
  }, 20_000);

  it('removes only the exact IP and opens the multiply matched rule in the existing editor without writing', async () => {
    const page=await browser.newPage({viewport:{width:390,height:760},hasTouch:true});
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin+'/__mobile-log-recovery?android');
      await page.getByRole('tab',{name:'Active',exact:true}).click();
      await page.waitForFunction(()=>!!(window as any).__mobileLogRecovery.detail);
      await page.evaluate(()=>{
        const state=(window as any).__mobileLogRecovery;
        state.seedRemoval();
        state.ruleMode(false);
        state.detail({reset:true,generation:1,sequence:1,at:Date.now(),connections:[
          {id:'remove-ip-fixture',chains:['direct'],rule:'direct',metadata:{host:'connection.test',destinationIP:'203.0.113.21'}}]});
      });
      await page.getByRole('button',{name:en.mobileConnections.rowMore,exact:true}).tap();
      const sheet=page.getByRole('dialog',{name:en.mobileConnections.actions,exact:true});
      const remove=sheet.getByRole('button',{name:en.rules.removeFromRule,exact:true});
      await sheet.getByRole('tab',{name:en.connections.ruleSubjects.ip,exact:true}).click();
      await remove.click();
      const target=sheet.locator('[data-conn-remove-row="remove:remove-ip"]');
      await target.getByRole('button',{name:en.rules.removeValueAction+' Host IP fixture',exact:true}).click();
      await page.waitForFunction(()=> (window as any).__mobileLogRecovery.ruleWrites.length===1);
      expect(await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[0])).toMatchObject({
        expected:{values:['203.0.113.21/32','203.0.113.0/24']},next:{values:['203.0.113.0/24']},plane:'route',
      });
      await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[0].finish('saved'));
      await target.waitFor({state:'detached'});
      await sheet.getByRole('tab',{name:en.connections.ruleSubjects.domain,exact:true}).click();
      await remove.click();
      const ambiguous=sheet.locator('[data-conn-remove-row="remove:multiple-remove"]');
      await ambiguous.getByRole('button',{name:en.rules.editTitle+' Multiple matches fixture',exact:true}).click();
      const edit=page.getByRole('dialog',{name:en.rules.editTitle,exact:true});
      expect(await edit.locator('#mrf-name').inputValue()).toBe('Multiple matches fixture');
      expect(await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites.length)).toBe(1);
    } finally { await page.close(); }
  },20_000);

  it.each(['Active', 'Ended'] as const)('adds an existing rule directly from the %s target row', async (segment) => {
    const page = await browser.newPage({viewport:{width:320,height:720}});
    page.setDefaultTimeout(4500);
    try {
      await page.goto(origin + '/__mobile-log-recovery?android');
      await page.getByRole('tab',{name:segment,exact:true}).click();
      const feed = segment === 'Active' ? 'detail' : 'closed';
      await page.waitForFunction(feed=>!!(window as any).__mobileLogRecovery[feed],feed);
      await page.evaluate(feed=>{
        const at=Date.now();
        const entry={id:'inline-add-test',chains:['direct'],rule:'direct',metadata:{host:'connection.test'}};
        const state=(window as any).__mobileLogRecovery;
        state.ruleMode(feed==='closed');
        state[feed]({reset:true,generation:1,sequence:1,at,
          connections:feed==='detail'?[entry]:[{entry,closedAt:at*1e6}]});
      },feed);
      await page.getByRole('button',{name:en.mobileConnections.rowMore,exact:true}).click();
      const dialog = page.getByRole('dialog',{name:en.mobileConnections.actions,exact:true});
      const trigger = dialog.getByRole('button',{name:en.mobileConnections.addRule,exact:true});
      await trigger.click();
      const target = dialog.getByRole('group',{name:'Existing fixture rule',exact:true});
      const add = target.getByRole('button',{name:en.common.add + ' Existing fixture rule',exact:true});
      const alternate = dialog.getByRole('group',{name:'Rule needing a condition',exact:true});
      expect(await dialog.getByRole('group',{name:'Blocked rule',exact:true}).getByRole('button').count()).toBe(0);
      expect(await dialog.locator('.mc-conn-add-row .mc-sheet-item-sub').count()).toBe(0);
      expect(await target.textContent()).toBe('Existing fixture rule'+en.common.add);
      expect(await alternate.textContent()).toBe('Rule needing a condition'+en.common.add);
      await target.getByText('Existing fixture rule',{exact:true}).click();
      expect(await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites.length)).toBe(0);
      const rowBefore = await target.elementHandle();
      await add.press('Enter');
      await page.waitForFunction(()=> (window as any).__mobileLogRecovery.ruleWrites.length===1);
      await expect.poll(()=>add.isDisabled()).toBe(true);
      expect(await add.getAttribute('aria-busy')).toBe('true');
      expect(await alternate.getByRole('button').isDisabled()).toBe(true);
      expect(await target.getByText(en.rules.appendedBadge,{exact:true}).count()).toBe(0);
      expect(await target.getByText(en.home.stagedOnlyBadge,{exact:true}).count()).toBe(0);
      const request = await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[0]);
      if(segment==='Active'){
        expect(request.plane).toBe('route');
        expect(request.expected.values).toEqual(['existing.test']);
        expect(request.next.values).toEqual(['existing.test','connection.test']);
        await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[0].finish('rejected'));
        await dialog.getByRole('alert').getByText(en.rules.appendFail,{exact:true}).waitFor();
        await expect.poll(()=>add.evaluate(el=>el===document.activeElement)).toBe(true);
        expect(await trigger.getAttribute('aria-expanded')).toBe('true');
        await add.click();
        await page.waitForFunction(()=> (window as any).__mobileLogRecovery.ruleWrites.length===2);
        await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[1].finish('saved'));
      } else {
        expect(request.entityPath).toEqual(['trafficRules','fixture-rule']);
        expect(request.nextValue.values).toEqual(['existing.test','connection.test']);
        await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[0].finish('manual'));
        await target.getByText(en.home.stagedOnlyBadge,{exact:true}).waitFor();
        expect(await target.getByText(en.rules.appendedBadge,{exact:true}).count()).toBe(0);
        await page.evaluate(()=> (window as any).__mobileLogRecovery.approveFixtureRule('fixture-rule'));
      }
      await target.getByText(en.rules.appendedBadge,{exact:true}).waitFor();
      expect(await target.evaluate((el,before)=>el===before,rowBefore)).toBe(true);
      await expect.poll(()=>target.evaluate(el=>el===document.activeElement)).toBe(true);
      expect(await add.count()).toBe(0);
      expect(await target.getByRole('button').count()).toBe(0);
      expect(await target.textContent()).toBe('Existing fixture rule'+en.rules.appendedBadge);
      expect(await trigger.getAttribute('aria-expanded')).toBe('true');
      expect(await dialog.locator('.mc-conn-target-picked').count()).toBe(0);
      expect(await dialog.getByText(/Added connection\.test to/).count()).toBe(0);
      expect(await page.getByRole('dialog').count()).toBe(1);
      expect(await target.evaluate(el=> el.scrollWidth <= el.clientWidth)).toBe(true);
      expect(await alternate.getByRole('button').count()).toBe(1);
      if(segment==='Active'){
        const pending = alternate.getByRole('button');
        const before = await alternate.elementHandle();
        await pending.click();
        await page.waitForFunction(()=> (window as any).__mobileLogRecovery.ruleWrites.length===3);
        const newCondition=await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[2].next);
        expect(newCondition.conditions).toEqual([{type:'ipCidr',values:['192.0.2.1']},{type:'domain',values:['connection.test']}]);
        await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[2].finish('saved'));
        await alternate.getByText(en.rules.appendedBadge,{exact:true}).waitFor();
        expect(await alternate.evaluate((el,previous)=>el===previous,before)).toBe(true);
        // The independent disclosure owns removal; there is no Remove in Add.
        expect(await dialog.locator('[data-conn-remove-action]').count()).toBe(0);
        await dialog.getByRole('button',{name:en.rules.removeFromRule,exact:true}).click();
        const removal = dialog.locator('[data-conn-remove-row="remove:fixture-rule"]');
        expect(await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites.length)).toBe(3);
        await removal.getByRole('button',{name:en.rules.removeValueAction+' Existing fixture rule',exact:true}).click();
        await page.waitForFunction(()=> (window as any).__mobileLogRecovery.ruleWrites.length===4);
        expect(await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[3].next.values)).toEqual(['existing.test']);
        await page.evaluate(()=> (window as any).__mobileLogRecovery.ruleWrites[3].finish('saved'));
        await removal.waitFor({state:'detached'});
        await trigger.click();
        await target.getByRole('button',{name:en.common.add+' Existing fixture rule',exact:true}).waitFor();
      }
    } finally {
      await page.close();
    }
  }, 20_000);

  it.each([['Active', 'detail'], ['Ended', 'closed']] as const)('hands %s pagination to the UIKit bridge without duplicating controls', async (tab, feed) => {
    const page = await browser.newPage({ viewport: { width: 678, height: 466 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?ios-actions');
      await page.getByRole('tab', { name: tab, exact: true }).click();
      await page.waitForFunction(kind => !!(window as any).__mobileLogRecovery[kind], feed);
      const body = page.locator('.mc-body');
      expect(await body.getAttribute('aria-busy')).toBe('true');
      expect(await body.locator('[data-list-empty], [role="list"]').count()).toBe(0);
      await page.evaluate(kind => {
        const at = Date.now();
        const entries = Array.from({ length: 101 }, (_, i) => ({
          id: 'pager-' + i, chains: ['direct'], rule: 'direct', metadata: { host: 'pager-' + i + (i < 30 ? '.subset.test' : '.test') },
        }));
        (window as any).__mobileLogRecovery[kind]({ reset: true, generation: 1, sequence: 1, at,
          connections: kind === 'detail' ? entries : entries.map(entry => ({ entry, closedAt: at * 1e6 })) });
      }, feed);
      const request = async (pagePrefix = 'Page 1 of ') => (await page.waitForFunction(pagePrefix => {
        const action = (window as any).__mobileLogRecovery.pageAction;
        return action?.items.map((item: { kind: string }) => item.kind).join() === 'more,next,previous' &&
          action.items[1].value?.startsWith(pagePrefix) && action;
      }, pagePrefix)).jsonValue();
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const first = await request();
      expect(await body.getAttribute('aria-busy')).toBeNull();
      expect(first.items[1].disabled).toBe(false);
      expect(first.items[2].disabled).toBe(true);
      expect(await present(first.id)).toBe(true);
      expect(await page.getByRole('button', { name: en.common.nextPage, exact: true }).count()).toBe(0);
      await page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'next'), first.id);
      const second = await request('Page 2 of ');
      expect(second.id).toBe(first.id);
      expect(second.items[2].disabled).toBe(false);
      expect(await page.getByRole('button', { name: en.common.previousPage, exact: true }).count()).toBe(0);
      expect(await page.locator('.mc-pager-status').isVisible()).toBe(true);
      await page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'next'), second.id);
      await request('Page 3 of ');
      await openSearch(page);
      await page.getByRole('searchbox').fill('subset');
      const filtered = await request('Page 1 of 2');
      expect(filtered.items[2].disabled).toBe(true);
      expect(await page.locator('.mc-pager-status').textContent()).toBe('1–20 of 30');
      await page.evaluate(() => {
        window.__polarisIosViewport!.value.verticalBarLayout = { frame: { x: 0, y: 344, width: 80, height: 100 } };
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      });
      const compact = await page.waitForFunction(() => {
        const action = (window as any).__mobileLogRecovery.pageAction;
        return action?.items.map((item: { kind: string }) => item.kind).join() === 'more' && action;
      }).then(handle => handle.jsonValue());
      expect(await present(second.id)).toBe(false);
      expect(await present(compact.id)).toBe(true);
      const previous = page.getByRole('button', { name: en.common.previousPage, exact: true });
      expect(await previous.isVisible()).toBe(true);
      await page.getByRole('button', { name: en.common.nextPage, exact: true }).press('Enter');
      await previous.and(page.locator(':focus')).waitFor();

    } finally { await page.close(); }
  }, 15_000);

  it('uses native log paging only for a multi-page window and restores Web paging on rotation', async () => {
    const page = await browser.newPage({ viewport: { width: 678, height: 466 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?ios-actions');
      await page.evaluate(() => document.documentElement.style.setProperty('--safe-b', '34px'));
      const frost = () => page.locator('.m-scroll').evaluate(el => getComputedStyle(el, '::after').height);
      await expect.poll(frost).toBe('46px');
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      expect(await frost()).toBe('46px');
      const actions = async (kinds: string, value?: string) => (await page.waitForFunction(({ kinds, value }) => {
        const action = (window as any).__mobileLogRecovery.pageAction;
        return action?.items.map((item: { kind: string }) => item.kind).join() === kinds &&
          (!value || action.items[1].value === value) && action;
      }, { kinds, value })).jsonValue();
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const step = (id: string, kind: 'previous' | 'next') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      const prev = page.getByRole('button', { name: en.common.previousPage, exact: true });
      const next = page.getByRole('button', { name: en.common.nextPage, exact: true });
      const railHeight = (height: number) => page.evaluate(height => {
        window.__polarisIosViewport!.value.verticalBarLayout = { frame: { x: 0, y: 52, width: 80, height } };
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      }, height);
      await railHeight(100);
      const one = await actions('more');
      expect(await present(one.id)).toBe(true);
      expect(await page.locator('.mc-pager').isVisible()).toBe(false);
      // The status line stands just above the home indicator, under a pane with its whole border.
      expect(await page.locator('.mc-log-footer').evaluate(footer => {
        const pane = footer.closest('.mc')!.querySelector('.mc-body')!, { top, bottom } = footer.getBoundingClientRect();
        const edge = getComputedStyle(footer.closest('.m-scroll')!, '::after');
        return [innerHeight - bottom, top - pane.getBoundingClientRect().bottom, getComputedStyle(pane).borderBottomWidth,
          Number(getComputedStyle(footer).zIndex) > Number(edge.zIndex)];
      })).toEqual([14, 8, '1px', true]);
      await hydrate(page, 0, Array.from({ length: LOG_PAGE_SIZE * 2 + 1 }, (_, i) => row(i + 1, `native paging ${i + 1}`)));
      await prev.waitFor();
      expect((await actions('more')).id).toBe(one.id);
      expect(await present(one.id)).toBe(true);
      expect(await prev.isEnabled()).toBe(true);
      await railHeight(414);
      const last = await actions('more,next,previous', 'Page 3 of 3');
      expect(last.id).not.toBe(one.id);
      expect(await prev.isVisible()).toBe(false);
      expect(last.items.slice(1).map((item: { disabled: boolean; value?: string }) =>
        [item.disabled, item.value])).toEqual([[true, 'Page 3 of 3'], [false, 'Page 3 of 3']]);
      expect(await present(last.id)).toBe(true);
      expect(await prev.count()).toBe(0);
      expect(await next.count()).toBe(0);
      await openSearch(page);
      expect(await page.locator('.mc-pager[aria-live="polite"]').isVisible()).toBe(true);
      await step(last.id, 'next');
      expect(await page.locator('[data-log-jump]').count()).toBe(0);
      await step(last.id, 'previous');
      const middle = await actions('more,next,previous', 'Page 2 of 3');
      await page.locator('[data-log-jump]').waitFor();
      expect(middle.id).toBe(last.id);
      expect(await prev.count()).toBe(0);
      expect(await next.count()).toBe(0);
      await step(middle.id, 'previous');
      const first = await actions('more,next,previous', 'Page 1 of 3');
      expect(first.id).toBe(last.id);
      expect(first.items.slice(1).map((item: { disabled: boolean; value?: string }) =>
        [item.disabled, item.value])).toEqual([[false, 'Page 1 of 3'], [true, 'Page 1 of 3']]);
      expect(await present(first.id)).toBe(true);

      await page.setViewportSize({ width: 700, height: 850 });
      await page.evaluate(() => {
        window.__polarisIosViewport!.value = { width: 700, height: 850, verticalBarSide: 'unspecified', isPad: false,
          reservedRegions: [], horizontalSizeClass: 'regular', verticalSizeClass: 'regular' };
        delete document.documentElement.dataset.mobileNavigationRail;
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      });
      await prev.waitFor();
      expect(await prev.isDisabled()).toBe(true);
      expect(await present(first.id)).toBe(false);
      await next.click();
      expect(await prev.isEnabled()).toBe(true);
    } finally { await page.close(); }
  }, 15_000);

  it.each([
    { platform: 'android' as const, width: 923, height: 411, safeTop: 24, keyboard: 142 },
    { platform: 'android' as const, width: 820, height: 396, safeTop: 24, keyboard: 137 },
    { platform: 'ios' as const, width: 874, height: 402, safeTop: 0, keyboard: 110 },
  ])('keeps $platform $width × $height landscape search and results reachable with the keyboard', async ({ platform, width, height, safeTop, keyboard }) => {
    const page = await fixture(platform);
    try {
      await page.setViewportSize({ width, height });
      await page.evaluate(({ platform, safeTop }) => {
        const style = document.documentElement.style;
        style.setProperty('--safe-t', `${safeTop}px`);
        if (platform === 'android') {
          style.setProperty('--safe-b', '24px');
          style.setProperty('--safe-l', '66px');
        }
      }, { platform, safeTop });
      const keyboardRows = Array.from({ length: LOG_PAGE_SIZE * 2 }, (_, i) => row(i + 1, `keyboard log ${i + 1}`));
      await hydrate(page, 0, keyboardRows);
      const search = page.getByRole('searchbox');
      const log = page.locator('.mc-logview');
      const dockInset = () => page.locator('.m-dock').evaluate(el => getComputedStyle(el).paddingBottom);
      const keyboardHeight = (height: number) => page.evaluate(({ height, platform }) => {
        if (platform === 'ios') {
          document.documentElement.style.setProperty('--ios-keyboard-visible-bottom', `${height}px`);
          return;
        }
        const viewport = window.visualViewport!;
        Object.defineProperty(viewport, 'height', { configurable: true, value: height });
        viewport.dispatchEvent(new Event('resize'));
      }, { height, platform });
      const visibleHeight = (selector: string, height: number) => page.locator(selector).evaluate((el, height) => {
        const { top, bottom } = el.getBoundingClientRect();
        const clip = el.closest('.m-scroll')!.getBoundingClientRect();
        return Math.max(0, Math.min(height, bottom, clip.bottom) - Math.max(0, top, clip.top));
      }, height);
      const readableRows = (selector: string) => page.locator(selector).evaluateAll((rows, keyboardTop) => rows.filter(el => {
        const rect = el.getBoundingClientRect();
        const pageClip = el.closest('.m-scroll')!.getBoundingClientRect();
        const paneClip = el.closest('.mc-logview')?.getBoundingClientRect() ?? pageClip;
        return rect.top >= Math.max(pageClip.top, paneClip.top) &&
          rect.bottom <= Math.min(pageClip.bottom, paneClip.bottom, keyboardTop) &&
          el.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
      }).length, keyboard);
      const pager = await page.locator('.mc-pager-status').textContent();
      if (platform === 'android') expect(await dockInset()).toBe('24px');
      await openSearch(page);
      const field = (await search.boundingBox())!;
      const dockSearch = await search.evaluate(el => Boolean(el.closest('.floating-actions-panel')));
      // Both Android viewports have room for a side companion, including the compact rail at 820px.
      if (platform === 'android') expect(dockSearch).toBe(true);
      if (dockSearch) {
        const trigger = (await page.locator('.m-dock .floating-actions-trigger').boundingBox())!;
        expect(field.x + field.width).toBeLessThanOrEqual(trigger.x);
      } else {
        const tabs = (await page.getByRole('tablist').boundingBox())!;
        expect(field.y + field.height / 2).toBeCloseTo(tabs.y + tabs.height / 2);
      }
      if (dockSearch) {
        await search.fill('keyboard log');
        await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.some(
          (request: { query: string }) => request.query === 'keyboard log'));
        await page.evaluate(rows => (window as any).__mobileLogRecovery.searches.find(
          (request: { query: string }) => request.query === 'keyboard log').resolve(rows), keyboardRows);
        await search.evaluate((input: HTMLInputElement) => input.setSelectionRange(2, 8, 'backward'));
      }
      await keyboardHeight(keyboard);
      await expect.poll(() => readableRows('.mc-log-line'), { message: 'a complete log line fits inside both scroll clips' }).toBeGreaterThan(0);
      if (platform === 'android') expect(await dockInset()).toBe('0px');
      await expect.poll(() => search.evaluate((el, keyboard) => {
        const bottom = el.getBoundingClientRect().bottom;
        return {
          focused: el === document.activeElement,
          aboveKeyboard: bottom <= keyboard,
          bottom,
          docked: Boolean(el.closest('.floating-actions-panel')),
        };
      }, keyboard)).toMatchObject({ focused: true, aboveKeyboard: true });
      if (dockSearch) {
        expect(await search.evaluate((input: HTMLInputElement) => ({
          value: input.value, start: input.selectionStart, end: input.selectionEnd, direction: input.selectionDirection,
        }))).toEqual({ value: 'keyboard log', start: 2, end: 8, direction: 'backward' });
        await search.fill('');
      }
      expect(await log.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
      const start = await log.evaluate(el => el.scrollTop);
      const box = (await log.boundingBox())!;
      await page.mouse.move(box.x + box.width / 2, box.y + 10);
      await page.mouse.wheel(0, start > 0 ? -200 : 200);
      await expect.poll(() => log.evaluate(el => el.scrollTop)).not.toBe(start);
      await page.getByRole('button', { name: 'Previous Page', exact: true }).click();
      expect(await page.locator('.mc-pager-status').textContent()).not.toBe(pager);
      await page.getByRole('button', { name: 'Next Page', exact: true }).click();
      await search.focus();
      await keyboardHeight(height);
      if (platform === 'android') expect(await dockInset()).toBe('24px');
      expect(await visibleHeight('.mc-logview', height)).toBeGreaterThan(80);
      expect(await page.locator('.mc-pager-status').textContent()).toBe(pager);

      await page.getByRole('tab', { name: 'Active', exact: true }).click();
      await page.waitForFunction(() => !!(window as any).__mobileLogRecovery.detail);
      await page.evaluate(() => (window as any).__mobileLogRecovery.detail({
        reset: true, generation: 1, sequence: 1, at: Date.now(),
        connections: Array.from({ length: 3 }, (_, i) => ({
          id: String(i), chains: ['direct'], rule: 'direct', metadata: { host: `host${i}.test` },
        })),
      }));
      await page.locator('.mc-row-main').first().waitFor();
      await openSearch(page);
      await keyboardHeight(keyboard);
      await expect.poll(() => readableRows('.mc-row'), { message: 'a complete connection row fits in the visible viewport' }).toBeGreaterThan(0);
      await search.fill('host0.test');
      await expect.poll(() => page.locator('.mc-row-main').count(), { timeout: 5000 }).toBe(1);
      if (dockSearch) await keyboardHeight(height);
      const switchTo = async (name: string, query: string) => {
        await page.getByRole('tab', { name, exact: true }).click();
        if (dockSearch) {
          const launcher = page.locator('.m-dock .floating-actions-trigger');
          expect(await launcher.getAttribute('aria-expanded')).toBe('false');
          await launcher.click();
          const toggle = page.locator('.m-dock .floating-actions-panel[data-expanded="true"] .m-toolbar-search-toggle');
          if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
        }
        expect(await search.inputValue()).toBe(query);
      };
      await switchTo('Ended', 'host0.test');
      await switchTo('Logs', '');
      await switchTo('Active', 'host0.test');
    } finally { await page.close(); }
  }, 15_000);

  it('keeps the Android portrait capsule steady with or without an action', async () => {
    const page = await fixture('android');
    try {
      const navigation = page.locator('.m-dock .m-nav');
      const launcher = page.locator('.m-dock .floating-actions-trigger');
      await page.evaluate(() => (window as any).__mobileLogRecovery.setLanguage('zh-CN'));
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.language() === 'zh-CN');
      const go = (name: string) => page.getByRole('tab', { name, exact: true }).click();
      for (const [width, capsule, action, leading] of [
        [320, 236, 44, 24],
        [375, 236, 44, 69.5],
        [390, 248, 48, 71],
        [414, 248, 48, 83],
      ]) {
        await page.setViewportSize({ width, height: 760 });
        await expect.poll(() => navigation.boundingBox()).toMatchObject({ x: leading, width: capsule, height: 52 });
        const marker = navigation.locator('[aria-current="page"]');
        await expect.poll(() => marker.evaluate(el => {
          const tab = el.getBoundingClientRect(), mark = document.querySelector('.m-nav-mark')!.getBoundingClientRect();
          return Math.abs(mark.x + mark.width / 2 - tab.x - tab.width / 2) < 1;
        })).toBe(true);
        const trigger = (await launcher.boundingBox())!;
        expect(trigger).toMatchObject({ width: action, height: action });
        expect(trigger.x).toBe(leading + capsule + 8);
        expect(width - trigger.x - trigger.width).toBeGreaterThanOrEqual(8);
        if (width === 320) {
          await launcher.click();
          const panel = page.locator('.m-dock .floating-actions-panel[data-expanded="true"]');
          await expect.poll(async () => {
            const navBox = await navigation.boundingBox();
            const panelBox = await panel.boundingBox();
            return navBox && panelBox ? navBox.y - panelBox.y - panelBox.height : null;
          }).toBeCloseTo(8, 1);
        }
        await go('概览');
        await expect.poll(() => launcher.count()).toBe(0);
        const overviewWidth = width === 320 ? 272 : capsule;
        await expect.poll(() => navigation.boundingBox()).toMatchObject({ x: (width - overviewWidth) / 2, width: overviewWidth, height: 52 });
        await go('日志');
      }
      await page.evaluate(() => {
        document.documentElement.style.setProperty('--safe-l', '18px');
        document.documentElement.style.setProperty('--safe-r', '32px');
      });
      await expect.poll(async () => {
        const nav = (await navigation.boundingBox())!;
        const button = (await launcher.boundingBox())!;
        return nav.x >= 18 && button.x >= nav.x + nav.width + 8 && button.x + button.width <= 414 - 32;
      }).toBe(true);
    } finally { await page.close(); }
  });

  it('centers Android portrait actions on the actual capsule after late safe insets and font scaling', async () => {
    const page = await fixture('android');
    try {
      const capsule = page.locator('.m-dock > .m-nav');
      const action = page.locator('.m-dock .floating-actions-trigger');
      await page.evaluate(() => (window as any).__mobileLogRecovery.setLanguage('ru'));
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.language() === 'ru');
      for (const [width, inset, scale] of [[390, 0, 1], [390, 24, 1], [390, 48, 2], [620, 24, 2]]) {
        await page.setViewportSize({ width, height: 860 });
        await page.evaluate(({ inset, scale }) => {
          document.documentElement.style.setProperty('--safe-b', inset + 'px');
          document.documentElement.style.setProperty('--font-scale', String(scale));
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
        }, { inset, scale });
        await expect.poll(async () => {
          const [nav, button] = await Promise.all([capsule.boundingBox(), action.boundingBox()]);
          return nav && button ? Math.abs(nav.y + nav.height / 2 - button.y - button.height / 2) : Infinity;
        }, { message: `width ${width}, inset ${inset}, scale ${scale}` }).toBeLessThan(0.2);
      }
    } finally { await page.close(); }
  });

  it('keeps the iOS Web companion centered when the bottom gesture inset changes', async () => {
    const page = await browser.newPage({ viewport: { width: 626, height: 890 }, hasTouch: true });
    page.setDefaultTimeout(3500);
    try {
      await page.goto(origin + '/__mobile-log-recovery?ios');
      await page.getByRole('tab', { name: 'Logs', exact: true }).tap();
      await page.evaluate(() => {
        const root = document.documentElement;
        delete root.dataset.mobileNavigationRail;
        root.dataset.iosBottomNavEdge = '';
      });
      const capsule = page.locator('.m-dock > .m-nav');
      const action = page.locator('.m-dock .floating-actions-trigger');
      for (const inset of [0, 17, 34]) {
        await page.evaluate(inset => document.documentElement.style.setProperty('--safe-b', inset + 'px'), inset);
        await expect.poll(async () => {
          const [nav, button] = await Promise.all([capsule.boundingBox(), action.boundingBox()]);
          return nav && button ? Math.abs(nav.y + nav.height / 2 - button.y - button.height / 2) : Infinity;
        }).toBeLessThan(0.2);
      }
      await action.press('Enter');
      const panel = page.locator('.m-dock .floating-actions-panel[data-expanded="true"]');
      await panel.getByRole('button', { name: en.common.search, exact: true }).and(page.locator(':focus')).waitFor();
      const opener = panel.getByRole('button', { name: en.mobileConnections.actions, exact: true });
      await opener.press('Enter');
      const sheet = page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true });
      await sheet.waitFor();
      await page.keyboard.press('Escape');
      await opener.and(page.locator(':focus')).waitFor();
      await action.press('Escape');
      expect(await action.evaluate(el => el === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  }, 15_000);

  it.each([[390, 720], [620, 360]])('keeps all Android connection actions reachable in a %i×%i split', async (width, height) => {
    const page = await browser.newPage({ viewport: { width, height }, hasTouch: true });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?android');
      await page.evaluate(() => {
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width: innerWidth, height: innerHeight, portraitBottomSide: 'right',
          verticalBarSide: 'unspecified', multiWindow: true, reservedRegions: [],
        } };
        window.dispatchEvent(new Event('polaris-android-viewport-change'));
      });
      await page.locator('html[data-android-multi-window] .m-dock .m-nav').waitFor();
      const launcher = page.locator('.m-dock .floating-actions-trigger');
      const dock = page.locator('.m-dock .floating-actions-panel');
      const previous = dock.getByRole('button', { name: en.common.previousPage, exact: true });
      const next = dock.getByRole('button', { name: en.common.nextPage, exact: true });
      for (const [tab, feed] of [['Active', 'detail'], ['Ended', 'closed'], ['Logs', 'logs']] as const) {
        await page.getByRole('tab', { name: tab, exact: true }).tap();
        await launcher.tap();
        expect(await previous.count()).toBe(0);
        expect(await next.count()).toBe(0);
        if (feed === 'logs') {
          await hydrate(page, 0, Array.from({ length: LOG_PAGE_SIZE + 1 }, (_, i) => row(i + 1, 'split log ' + i)));
        } else {
          await page.waitForFunction(feed => !!(window as any).__mobileLogRecovery[feed], feed);
          await page.evaluate(feed => {
            const at = Date.now();
            const rows = Array.from({ length: 101 }, (_, i) => ({
              id: 'split-' + i, chains: ['direct'], rule: 'direct', metadata: { host: 'split.test' },
            }));
            (window as any).__mobileLogRecovery[feed]({ reset: true, generation: 1, sequence: 1, at,
              connections: feed === 'detail' ? rows : rows.map(entry => ({ entry, closedAt: at * 1e6 })) });
          }, feed);
        }
        await previous.waitFor();
        await next.waitFor();
        expect(await previous.isEnabled()).toBe(feed === 'logs');
        expect(await next.isEnabled()).toBe(feed !== 'logs');
        const pager = page.locator('.mc-pager-status');
        const before = await pager.textContent();
        await (feed === 'logs' ? previous : next).tap();
        await expect.poll(() => pager.textContent()).not.toBe(before);
        const more = dock.getByRole('button', { name: en.mobileConnections.actions, exact: true });
        await more.tap();
        const sheet = page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true });
        await sheet.locator('[data-mobile-close]').tap();
        await sheet.waitFor({ state: 'detached' });
        await more.and(page.locator(':focus')).waitFor();
        await launcher.press('Escape');
        await dock.waitFor({ state: 'hidden' });
      }
    } finally { await page.close(); }
  }, 25_000);

  it('keeps log filters and paging usable across Android hinge layouts', async () => {
    const page = await fixture('android');
    page.setDefaultTimeout(5_000);
    try {
      await page.setViewportSize({ width: 1100, height: 800 });
      await page.evaluate(() => {
        document.documentElement.style.setProperty('--safe-l', '19px');
        document.documentElement.style.setProperty('--safe-r', '37px');
      });
      const rows = Array.from({ length: LOG_PAGE_SIZE * 2 + 1 }, (_, i) => row(i + 1, `fold log ${i + 1}`));
      await hydrate(page, 0, rows);
      const search = page.getByRole('searchbox');
      const log = page.locator('.mc-logview');
      const sheet = page.locator('.mc-sheet');
      const dock = page.locator('.m-dock .floating-actions-panel[data-expanded="true"]');
      const launcher = page.locator('.m-dock .floating-actions-trigger');
      const previous = dock.getByRole('button', { name: 'Previous Page', exact: true });
      const next = dock.getByRole('button', { name: 'Next Page', exact: true });
      const pager = page.locator('.mc-pager-status');
      const fold = async (x: number, y: number, width: number, height: number, side: 'left' | 'right' | 'unspecified', direction = 'ltr', multiWindow = false) => {
        await page.evaluate(async ({ x, y, width, height, side, direction, multiWindow }) => {
          document.documentElement.dir = direction;
          window.__polarisAndroidViewport = { sequence: (window.__polarisAndroidViewport?.sequence ?? 0) + 1,
            value: { width: innerWidth, height: innerHeight, verticalBarSide: side, multiWindow,
              reservedRegions: width || height ? [{ kind: 'division', x, y, width, height, orientation: x ? 'vertical' : 'horizontal' }] : [] } };
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        }, { x, y, width, height, side, direction, multiWindow });
      };
      const openDock = async () => {
        if (await launcher.getAttribute('aria-expanded') === 'false') await launcher.click();
        await dock.waitFor();
      };
      const expectInPane = async (control: Locator, pane: 'left' | 'lower') => {
        const box = (await control.boundingBox())!;
        if (pane === 'left') expect(box.x + box.width).toBeLessThanOrEqual(526);
        if (pane === 'lower') expect(box.y).toBeGreaterThanOrEqual(424);
      };

      await fold(526, 0, 48, 800, 'left');
      await openDock();
      await expectInPane(dock, 'left');
      await dock.getByRole('button', { name: en.mobileConnections.actions, exact: true }).click();
      await sheet.waitFor();
      await expectInPane(sheet, 'left');
      const innerTabs = sheet.getByRole('tablist', { name: en.mobileConnections.actions });
      await expectInPane(innerTabs, 'left');
      await innerTabs.getByRole('tab', { name: en.mobileConnections.logs.outputTab, exact: true }).click();
      await expectInPane(sheet.getByRole('button', { name: new RegExp(en.mobileActions.saveLogs) }), 'left');
      expect(await sheet.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
      await sheet.getByRole('button', { name: 'Cancel', exact: true }).click();
      await openSearch(page);
      await expectInPane(search, 'left');
      await search.fill('fold log');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 1);
      await page.evaluate(rows => (window as any).__mobileLogRecovery.searches[0].resolve(rows), rows);
      await previous.click();
      const held = await pager.textContent();
      const node = await log.elementHandle();
      expect(await page.locator('.mc-live-dot.off').count()).toBe(1);

      await fold(526, 0, 48, 800, 'right', 'rtl');
      await openDock();
      // Android book navigation is physically left, also when the text direction is RTL.
      await expectInPane(search, 'left');
      await expectInPane(previous, 'left');
      expect(await search.inputValue()).toBe('fold log');
      expect(await pager.textContent()).toBe(held);
      expect(await log.evaluate((el, node) => el === node, node)).toBe(true);

      await fold(1000, 0, 48, 800, 'left', 'rtl');
      await openDock();
      for (const control of [search, log, previous, next]) {
        expect(await control.evaluate(el => el.getBoundingClientRect().right)).toBeLessThanOrEqual(1000);
      }

      await page.evaluate(() => document.documentElement.style.setProperty('--safe-b', '24px'));
      await fold(0, 376, 1100, 48, 'unspecified');
      await openDock();
      await expectInPane(search, 'lower');
      await expect.poll(async () => {
        const [nav, button] = await Promise.all([page.locator('.m-dock > .m-nav').boundingBox(), launcher.boundingBox()]);
        return nav && button ? Math.abs(nav.y + nav.height / 2 - button.y - button.height / 2) : Infinity;
      }).toBeLessThan(0.2);
      expect(await log.evaluate(el => el.getBoundingClientRect().bottom)).toBeLessThanOrEqual(376);
      await next.click();
      expect(await next.isDisabled()).toBe(true);
      await previous.click();
      expect(await pager.textContent()).toBe(held);

      // With these safe insets the short software split falls back to the
      // in-page controls. Changing owners must preserve the query and page.
      await page.setViewportSize({ width: 620, height: 360 });
      await fold(0, 0, 0, 0, 'unspecified', 'ltr', true);
      await page.locator('html[data-android-multi-window]:not([data-fold-posture]) .m-nav').waitFor();
      await launcher.waitFor({ state: 'detached' });
      await page.locator('.mc-filter-row').getByRole('searchbox').waitFor();
      expect(await search.inputValue()).toBe('fold log');
      expect(await pager.textContent()).toBe(held);
      const inlinePager = page.locator('.mc-pager-acts');
      await inlinePager.getByRole('button', { name: en.common.nextPage, exact: true }).click();
      expect(await pager.textContent()).not.toBe(held);
      await inlinePager.getByRole('button', { name: en.common.previousPage, exact: true }).click();
      expect(await pager.textContent()).toBe(held);
      const operation = page.locator('.mc-head').getByRole('button', { name: en.mobileConnections.more, exact: true });
      await operation.click();
      await sheet.waitFor();
      await page.keyboard.press('Escape');
      await sheet.waitFor({ state: 'detached' });
      await operation.and(page.locator(':focus')).waitFor();

      await page.setViewportSize({ width: 1100, height: 800 });
      await fold(0, 376, 1100, 48, 'unspecified', 'ltr');
      await openDock();
      await expectInPane(search, 'lower');
      expect(await pager.textContent()).toBe(held);

      await page.setViewportSize({ width: 390, height: 844 });
      await fold(0, 0, 0, 0, 'unspecified');
      await openDock();
      expect(await search.inputValue()).toBe('fold log');
      expect(await pager.textContent()).toBe(held);
      expect(await log.evaluate((el, node) => el === node, node)).toBe(true);
    } finally { await page.close(); }
  }, 22_000);

  it('keeps the expanded log sheet gutter in a three-pane Android book', async () => {
    const page = await fixture('android');
    try {
      await page.setViewportSize({ width: 1080, height: 792 });
      const reportHinges = (positions: number[]) => page.evaluate(async positions => {
        window.__polarisAndroidViewport = {
          sequence: (window.__polarisAndroidViewport?.sequence ?? 0) + 1,
          value: { width: 1080, height: 792, verticalBarSide: 'unspecified',
            reservedRegions: positions.map(x => ({ kind: 'division', orientation: 'vertical', x, y: 0, width: 0, height: 792 })) },
        };
        window.dispatchEvent(new Event('polaris-android-viewport-change'));
        await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
      }, positions);
      await reportHinges([360, 720]);
      await page.locator('html[data-fold-book-multi]').waitFor();
      await hydrate(page, 0, [row(1, 'log inside the left pane')]);
      await openLogOperations(page);
      const sheet = page.locator('.mc-sheet');
      const readGutter = () => sheet.evaluate(el => {
        const style = getComputedStyle(el);
        const { left, right } = el.getBoundingClientRect();
        return [left, right, style.paddingInlineStart, style.paddingInlineEnd];
      });
      await expect.poll(readGutter).toEqual([0, 360, '32px', '32px']);
      const owner = await sheet.elementHandle();
      await reportHinges([720, 360]);
      expect(await readGutter()).toEqual([0, 360, '32px', '32px']);
      expect(await sheet.evaluate((el, original) => el === original, owner)).toBe(true);
      const fatal = sheet.getByRole('button', { name: 'FATAL', exact: true });
      const error = sheet.getByRole('button', { name: 'ERROR', exact: true });
      expect((await fatal.boundingBox())!.y).toBeGreaterThan((await error.boundingBox())!.y);
      expect(await sheet.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    } finally { await page.close(); }
  }, 12_000);

  it('shows the specific diagnostic toggle result only after the session reply', async () => {
    const page = await fixture();
    try {
      await openLogOperations(page);
      expect(await page.locator('.mc-sheet').evaluate(el =>
        el.parentElement!.getBoundingClientRect().bottom - el.getBoundingClientRect().bottom)).toBeCloseTo(0, 0);
      const sheet = page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true });
      await sheet.getByRole('tab', { name: en.logs.dock.diagnostics, exact: true }).click();
      const toggle = sheet.getByRole('button', { name: /Diagnostic Mode/ });
      const toast = page.locator('.m-toast-msg');
      for (const [index, enabled] of [true, false].entries()) {
        await toggle.click();
        await page.waitForFunction(index => (window as any).__mobileLogRecovery.diagnosticWrites.length > index, index);
        const message = enabled ? en.logs.diagnosticEnabled : en.logs.diagnosticDisabled;
        expect(await toast.filter({ hasText: message }).count()).toBe(0);
        expect(await toggle.isDisabled()).toBe(true);
        expect(await page.evaluate(index => (window as any).__mobileLogRecovery.diagnosticWrites[index].enabled, index)).toBe(enabled);
        await page.evaluate(({ index, enabled }) => (window as any).__mobileLogRecovery.diagnosticWrites[index].resolve(enabled), { index, enabled });
        await toast.filter({ hasText: message }).waitFor();
      }
      await page.setViewportSize({ width: 820, height: 350 });
      const panel = page.locator('.mc-sheet');
      const landscape = await panel.evaluate(el => {
        const sheet = el.getBoundingClientRect(), pane = el.parentElement!.getBoundingClientRect();
        return { bottomGap: pane.bottom - sheet.bottom, centerDelta: pane.left + pane.right - sheet.left - sheet.right,
          scrollable: el.scrollHeight > el.clientHeight };
      });
      expect(landscape.bottomGap).toBeCloseTo(0, 0);
      expect(landscape.centerDelta).toBeCloseTo(0, 0);
      await sheet.getByRole('tab', { name: en.logs.dock.diagnostics, exact: true }).press('ArrowLeft');
      await sheet.getByRole('tab', { name: en.mobileConnections.logs.viewTab, selected: true }).waitFor();
      await sheet.getByRole('button', { name: 'INFO', exact: true }).waitFor();
      expect(await sheet.getByRole('button', { name: en.mobileActions.back, exact: true }).count()).toBe(0);
      expect(await page.getByRole('dialog').count()).toBe(1);
    } finally {
      await page.close();
    }
  });

  it('keeps level and source in one Operations sheet and preserves guarded file handoffs', async () => {
    const page = await fixture();
    page.setDefaultTimeout(6000);
    try {
      await hydrate(page, 0, [{ ...row(1, 'sandbox row'), level: 'error' }]);
      await page.evaluate(() => (window as any).__mobileLogRecovery.levelMode(false));
      await openLogOperations(page);
      const sheet = page.getByRole('dialog', { name: en.mobileConnections.actions, exact: true });
      const view = sheet.getByRole('tab', { name: en.mobileConnections.logs.viewTab, exact: true });
      await expect.poll(() => view.evaluate(el => el === el.ownerDocument.activeElement)).toBe(true);
      await sheet.getByRole('button', { name: 'WARN', exact: true }).click();
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.levelWrites.length === 1);
      expect(await sheet.getByRole('button', { name: 'ERROR', exact: true }).isDisabled()).toBe(true);
      await sheet.getByRole('button', { name: en.logs.sourceApp, exact: true }).click();
      expect(await sheet.getByRole('button', { name: en.logs.sourceApp, exact: true }).getAttribute('aria-pressed')).toBe('true');
      await page.evaluate(() => (window as any).__mobileLogRecovery.levelWrites[0].resolve());
      await expect.poll(() => sheet.getByRole('button', { name: 'WARN', exact: true }).getAttribute('aria-pressed')).toBe('true');
      expect(await page.getByRole('dialog').count()).toBe(1);
      await page.evaluate(() => (window as any).__mobileLogRecovery.levelMode(true));
      await sheet.getByRole('button', { name: 'ERROR', exact: true }).click();
      await expect.poll(() => page.evaluate(() => (window as any).__mobileLogRecovery.stagedLevels)).toEqual(['error']);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.levelWrites.length)).toBe(1);

      const diag = sheet.getByRole('tab', { name: en.logs.dock.diagnostics, exact: true });
      await view.press('ArrowRight');
      await expect.poll(() => diag.evaluate(el => el === el.ownerDocument.activeElement)).toBe(true);
      const redact = sheet.getByRole('button', { name: new RegExp(en.logs.redact) });
      expect(await redact.textContent()).not.toContain(en.logs.redactTip);
      expect(await redact.getAttribute('aria-description')).toBe(en.logs.redactTip);
      await page.evaluate(() => (window as any).__mobileLogRecovery.privacy(true));
      expect(await redact.getAttribute('aria-pressed')).toBe('true');
      expect(await redact.isDisabled()).toBe(true);
      expect(await redact.textContent()).toContain(en.logs.privacyNote);
      expect(await redact.getAttribute('aria-description')).toBeNull();
      await page.evaluate(() => (window as any).__mobileLogRecovery.privacy(false));
      expect(await redact.textContent()).not.toContain(en.logs.privacyNote);

      const output = sheet.getByRole('tab', { name: en.mobileConnections.logs.outputTab, exact: true });
      await diag.press('End');
      expect(await output.getAttribute('aria-selected')).toBe('true');
      const labels = [en.mobileActions.copyLogs, en.mobileActions.report, en.mobileActions.saveLogs, en.logs.clear];
      const rows = sheet.locator('[data-log-action-section="output"] .mc-sheet-item');
      expect(await rows.count()).toBe(labels.length);
      const glyphs = await rows.evaluateAll(els => els.map(el => el.querySelector('svg')?.innerHTML));
      expect(glyphs.every(Boolean)).toBe(true);
      expect(new Set(glyphs).size).toBe(glyphs.length);
      await rows.nth(3).click();
      await sheet.getByRole('button', { name: new RegExp(en.logs.clearConfirm) }).waitFor();
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.clears)).toBe(0);
      await sheet.getByRole('button', { name: new RegExp(en.mobileActions.report) }).click();
      await sheet.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.exports)).toEqual(['report']);
      await openLogOperations(page);
      await output.click();
      await sheet.getByRole('button', { name: new RegExp(en.mobileActions.saveLogs) }).click();
      await sheet.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.exports)).toEqual(['report', 'logs']);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.clears)).toBe(0);
      await openLogOperations(page);
      await output.click();
      await sheet.getByRole('button', { name: new RegExp(en.mobileActions.copyLogs) }).click();
      await sheet.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.copiedLogs[0])).toContain('sandbox row');
      await openLogOperations(page);
      await output.click();
      await sheet.getByRole('button', { name: new RegExp('^' + en.logs.clear) }).click();
      await sheet.getByRole('button', { name: new RegExp(en.logs.clearConfirm) }).click();
      await sheet.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.clears)).toBe(1);
    } finally { await page.close(); }
  }, 30_000);

  it('makes listener failure visible, retries with a new owner, and becomes live only after valid hydration', async () => {
    const page = await fixture();
    try {
      await page.setViewportSize({ width: 780, height: 240 });
      await page.evaluate(() => {
        const root = document.documentElement;
        root.dataset.mobileOs = 'android';
        root.style.setProperty('--font-scale', '1.5');
        root.style.setProperty('--safe-b', '18px');
        (window as any).__mobileLogRecovery.listeners[0].reject(new Error('fixture-private-error'));
      });
      const error = page.locator('[data-log-stream-error]');
      await error.waitFor();
      expect(await error.textContent()).toContain('The live log stream could not connect.');
      expect(await error.textContent()).not.toContain('fixture-private-error');
      expect(await page.locator('.mc-live').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.reads.length)).toBe(0);
      await error.getByRole('button', { name: 'Retry', exact: true }).click();
      await ready(page, 1, 0);
      expect(await page.locator('.mc-live').count()).toBe(0);
      // A failed listener must not remain a writer after the new owner starts.
      await page.evaluate(rows => (window as any).__mobileLogRecovery.listeners[0].callback(rows), [row(90, 'obsolete listener')]);
      await page.evaluate(() => (window as any).__mobileLogRecovery.reads[0].resolve(null));
      await error.waitFor();
      expect(await page.locator('.mc-log-line').count()).toBe(0);
      await error.getByRole('button', { name: 'Retry', exact: true }).click();
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.listeners.length === 3);
      await page.evaluate(() => (window as any).__mobileLogRecovery.listeners[2].resolve());
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.reads.length === 2);
      const recovered = Array.from({ length: LOG_PAGE_SIZE }, (_, i) => row(i + 1, `earlier record ${i}`));
      await page.evaluate(rows => (window as any).__mobileLogRecovery.reads[1].resolve(rows), [...recovered, row(LOG_PAGE_SIZE + 1, 'reconnected')]);
      await page.getByText('reconnected', { exact: true }).waitFor();
      expect(await error.count()).toBe(0);
      expect(await page.locator('.mc-live').count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.listeners[1].off)).toBe(1);
      await page.getByRole('button', { name: 'Previous Page', exact: true }).click();
      await page.getByText('earlier record 0', { exact: true }).waitFor();
    } finally { await page.close(); }
  });

  it('keeps paused records frozen through failure and retry, merging history and pending ids once', async () => {
    const page = await fixture();
    try {
      await hydrate(page, 0, [row(1, 'frozen first')]);
      await openLogOperations(page);
      await page.locator('.mc-sheet-item').filter({ hasText: 'Auto-Scroll' }).click();
      await page.getByRole('button', { name: 'Cancel', exact: true }).click();
      await page.evaluate(rows => (window as any).__mobileLogRecovery.listeners[0].callback(rows), [row(2, 'buffered second')]);
      await page.getByRole('tab', { name: 'Overview', exact: true }).click();
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      await ready(page, 1);
      await page.evaluate(() => (window as any).__mobileLogRecovery.reads[1].reject(new Error('fixture read failed')));
      await page.locator('[data-log-stream-error]').getByRole('button', { name: 'Retry', exact: true }).click();
      await hydrate(page, 2, [row(1, 'frozen first'), row(2, 'buffered second'), row(3, 'retry third')]);
      expect(await page.locator('.mc-log-line').count()).toBe(1);
      expect(await page.locator('.mc-log-line').textContent()).toContain('frozen first');
      expect(await page.locator('[data-log-jump] .mc-cnt').textContent()).toBe('2');
      await page.locator('[data-log-jump]').click();
      await page.getByText('retry third', { exact: true }).waitFor();
      expect(await page.locator('.mc-log-line').count()).toBe(3);
    } finally { await page.close(); }
  });

  it('keeps a paused 500-result search page stable until follow resumes', async () => {
    const page = await fixture();
    try {
      await page.setViewportSize({ width: 320, height: 923 });
      await page.evaluate(() => {
        document.documentElement.style.setProperty('--font-scale', '1.5');
        (window as any).__mobileLogRecovery.setLanguage('ru');
      });
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.language() === 'ru');
      const log = page.locator('.mc-logview');
      const append = (rows: LogRow[]) => page.evaluate(rows => {
        (window as any).__mobileLogRecovery.listeners[0].callback(rows);
      }, rows);
      // Keep one overflowing entry on the single-row page and both full pages under test.
      const rows = Array.from({ length: 500 }, (_, index) =>
        row(index + 1, `matching ${index + 1}${[120, 460, 480].includes(index) ? ` ${'fixture-segment/'.repeat(20)}` : ''}`));
      await hydrate(page, 0, []);
      const empty = (await log.boundingBox())!;
      expect(await page.locator('.mc-pager').getByRole('button').count()).toBe(0);
      await append(rows.slice(0, 1));
      await page.getByText('matching 1', { exact: true }).waitFor();
      expect(await log.boundingBox()).toEqual(empty);
      await append(rows.slice(1, 121));
      await page.getByText('121–121 из 121', { exact: true }).waitFor();
      expect(await log.boundingBox()).toEqual(empty);
      await page.setViewportSize({ width: 320, height: 600 });
      await expect.poll(() => log.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
      await page.setViewportSize({ width: 320, height: 923 });
      await append(rows.slice(121));
      await page.getByText('481–500 из 500', { exact: true }).waitFor();
      expect(await log.boundingBox()).toEqual(empty);
      await expect.poll(() => log.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
      expect(await page.locator('.m-scroll').evaluate(el => el.scrollHeight - el.clientHeight)).toBe(0);
      const footer = page.locator('.mc-log-footer');
      const pager = footer.locator('[data-pager]');
      await pager.waitFor({ state: 'visible' });
      const footerBox = (await footer.boundingBox())!;
      const pagerBox = (await pager.boundingBox())!;
      const viewport = (await page.locator('.m-screen-viewport').boundingBox())!;
      const padding = await page.locator('.m-page').evaluate(el => parseFloat(getComputedStyle(el).paddingBottom));
      const footerBottom = footerBox.y + footerBox.height;
      // Status and pager are centered in the footer and can have different font heights.
      expect(footerBottom).toBeLessThanOrEqual(viewport.y + viewport.height);
      expect(Math.abs(footerBottom - (viewport.y + viewport.height - padding))).toBeLessThan(1);
      expect(pagerBox.x).toBeGreaterThanOrEqual(footerBox.x);
      expect(pagerBox.x + pagerBox.width).toBeLessThanOrEqual(footerBox.x + footerBox.width);
      expect(pagerBox.y).toBeGreaterThanOrEqual(footerBox.y);
      expect(pagerBox.y + pagerBox.height).toBeLessThanOrEqual(footerBottom);
      await page.evaluate(() => (window as any).__mobileLogRecovery.setLanguage('en-US'));
      await openSearch(page);
      const search = page.getByRole('searchbox');
      await search.fill('matching');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 1);
      await page.evaluate(rows => (window as any).__mobileLogRecovery.searches[0].resolve(rows), rows);
      await page.getByText('481–500 of 500', { exact: true }).waitFor();
      await page.getByRole('button', { name: 'Previous Page', exact: true }).click();
      await page.getByText('461–480 of 500', { exact: true }).waitFor();
      const lines = page.locator('.mc-log-line');
      const history = await lines.allTextContents();
      expect(history).toHaveLength(20);
      expect(history[0]).toContain('matching 461');
      const pausedOffset = await log.evaluate(el => { el.scrollTop = 24; return el.scrollTop; });
      expect(pausedOffset).toBeGreaterThan(0);
      await page.setViewportSize({ width: 320, height: 600 });
      const resizedOffset = await log.evaluate(async el => {
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        return el.scrollTop;
      });
      expect(resizedOffset).toBeCloseTo(pausedOffset, 0);
      await page.setViewportSize({ width: 320, height: 923 });

      await page.evaluate(rows => (window as any).__mobileLogRecovery.listeners[0].callback(rows), [row(501, 'matching 501')]);
      await page.locator('[data-log-jump] .mc-cnt').getByText('1', { exact: true }).waitFor();
      expect(await lines.allTextContents()).toEqual(history);
      await page.getByText('461–480 of 500', { exact: true }).waitFor();

      const noise = Array.from({ length: 500 }, (_, index) => row(502 + index, 'unrelated'));
      await page.evaluate(rows => (window as any).__mobileLogRecovery.listeners[0].callback(rows), noise);
      await page.locator('[data-log-jump] .mc-cnt').getByText('500', { exact: true }).waitFor();
      const latest = row(1002, 'matching 1002');
      await page.getByRole('tab', { name: 'Overview', exact: true }).click();
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      await hydrate(page, 1, [...noise.slice(1), latest]);
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 2);
      await page.evaluate(async rows => {
        (window as any).__mobileLogRecovery.searches[1].resolve(rows);
        for (let frame = 0; frame < 2; frame++) await new Promise(requestAnimationFrame);
      }, [...rows.slice(2), row(501, 'matching 501'), latest]);
      expect(await lines.allTextContents()).toEqual(history);
      await page.getByText('461–480 of 500', { exact: true }).waitFor();

      await page.locator('[data-log-jump]').click();
      await page.getByText('matching 501', { exact: true }).waitFor();
      await page.getByText('matching 1002', { exact: true }).waitFor();
      await page.getByText('481–500 of 500', { exact: true }).waitFor();
      expect(await lines.count()).toBe(20);
    } finally { await page.close(); }
  });

  it('ignores late callbacks and snapshot errors after tab exit or unmount, and retires only their tokens', async () => {
    const page = await fixture();
    try {
      await ready(page, 0);
      await page.getByRole('tab', { name: 'Overview', exact: true }).click();
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      await hydrate(page, 1, [row(10, 'new owner')]);
      await page.evaluate(rows => {
        const state = (window as any).__mobileLogRecovery;
        state.listeners[0].callback(rows); state.reads[0].resolve(rows);
      }, [row(100, 'obsolete owner')]);
      expect(await page.getByText('obsolete owner', { exact: true }).count()).toBe(0);
      expect(await page.locator('[data-log-stream-error]').count()).toBe(0);
      const oldToken = await page.evaluate(() => (window as any).__mobileLogRecovery.reads[0].id as string);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.unsubscribed)).toContain(oldToken);
      await page.evaluate(() => (window as any).__mobileLogRecovery.hide());
      await page.getByText('Fixture hidden', { exact: true }).waitFor();
      await page.evaluate(rows => (window as any).__mobileLogRecovery.listeners[1].callback(rows), [row(101, 'after unmount')]);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.listeners[1].off)).toBe(1);
      await page.evaluate(() => (window as any).__mobileLogRecovery.show());
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      await ready(page, 2);
      await page.evaluate(() => (window as any).__mobileLogRecovery.hide());
      await page.getByText('Fixture hidden', { exact: true }).waitFor();
      await page.evaluate(() => (window as any).__mobileLogRecovery.reads[2].reject(new Error('obsolete rejection')));
      await page.evaluate(() => (window as any).__mobileLogRecovery.show());
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      await hydrate(page, 3, [row(20, 'fresh mount')]);
      expect(await page.locator('[data-log-stream-error]').count()).toBe(0);
      expect(await page.locator('.mc-log-line').count()).toBe(1);
    } finally { await page.close(); }
  });

  it('cancels obsolete searches and preserves the current query across a visible failure and retry', async () => {
    const page = await fixture();
    try {
      await hydrate(page, 0, [row(1, 'original history')]);
      await openSearch(page);
      const search = page.getByRole('searchbox');
      await search.fill('alpha');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 1);
      await search.fill('beta');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 2);
      await page.evaluate(rows => (window as any).__mobileLogRecovery.searches[1].resolve(rows), [row(2, 'beta current')]);
      await page.getByText('beta current', { exact: true }).waitFor();
      await page.evaluate(() => (window as any).__mobileLogRecovery.searches[0].reject(new Error('obsolete search')));
      expect(await page.locator('[data-log-stream-error]').count()).toBe(0);
      await search.fill('gamma');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 3);
      await page.evaluate(() => (window as any).__mobileLogRecovery.searches[2].reject(new Error('current search failed')));
      await page.locator('[data-log-stream-error]').waitFor();
      expect(await page.locator('[data-log-stream-error]').textContent()).toContain('Operation failed');
      expect(await page.locator('[data-log-stream-error]').textContent()).not.toContain('live log stream could not connect');
      expect(await page.locator('.mc-live').count()).toBe(1);
      await page.locator('[data-log-stream-error]').getByRole('button', { name: 'Retry', exact: true }).click();
      await hydrate(page, 1, [row(1, 'original history')]);
      expect(await search.inputValue()).toBe('gamma');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 4);
      await page.evaluate(rows => (window as any).__mobileLogRecovery.searches[3].resolve(rows), [row(3, 'gamma recovered')]);
      await page.getByText('gamma recovered', { exact: true }).waitFor();
      expect(await page.locator('[data-log-stream-error]').count()).toBe(0);
      await search.fill('');
      await page.getByText('original history', { exact: true }).waitFor();
    } finally { await page.close(); }
  });

  it('retries the same query when listener readiness and hydration resolve immediately without an observable ready change', async () => {
    const page = await fixture();
    try {
      await hydrate(page, 0, [row(1, 'retained history')]);
      await openSearch(page);
      const search = page.getByRole('searchbox');
      await search.fill('instant');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 1);
      await page.evaluate(() => (window as any).__mobileLogRecovery.searches[0].reject(new Error('query failed')));
      const error = page.locator('[data-log-stream-error]');
      await error.waitFor();
      expect(await page.locator('.mc-live').count()).toBe(1);
      await page.evaluate(rows => {
        const state = (window as any).__mobileLogRecovery;
        state.immediateReady = true;
        state.immediateReconnectRows = rows;
      }, [row(1, 'retained history')]);
      await error.getByRole('button', { name: 'Retry', exact: true }).click();
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 2);
      expect(await search.inputValue()).toBe('instant');
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.searches.map((request: any) => ({
        query: request.query, level: request.level, source: request.source,
      })))).toEqual([
        { query: 'instant', level: 'info', source: 'all' },
        { query: 'instant', level: 'info', source: 'all' },
      ]);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.listeners.length)).toBe(2);
      expect(await page.evaluate(() => (window as any).__mobileLogRecovery.listeners[0].off)).toBe(1);
      await page.evaluate(rows => (window as any).__mobileLogRecovery.searches[1].resolve(rows), [row(2, 'instant recovered')]);
      await page.getByText('instant recovered', { exact: true }).waitFor();
      expect(await error.count()).toBe(0);
      expect(await page.locator('.mc-live').count()).toBe(1);
      await search.fill('');
      await page.getByText('retained history', { exact: true }).waitFor();
    } finally { await page.close(); }
  });

  // Entering the page restarts the backend connection stream, so the first ranking frame arrives
  // late. The first committed Overview after a remount must already show the last ranking of the
  // same session; without the cache it commits "Loading connections…" first.
  it('repaints the last ranking of the same session on the first frame after a remount', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?android');
      await page.evaluate(() => (window as any).__mobileLogRecovery.status({ running: true, mainGeneration: 7 }));
      await page.waitForFunction(() => !!(window as any).__mobileLogRecovery.aggregate);
      await page.evaluate(() => (window as any).__mobileLogRecovery.aggregate({ mainGeneration: 7, total: 3, at: Date.now(),
        hosts: [{ name: 'ranked.test', count: 3 }], outbounds: [{ name: 'Direct', count: 3 }] }));
      await page.locator('[data-segment="overview"]').getByText('ranked.test', { exact: true }).waitFor();
      const remount = () => page.evaluate(async () => {
        const state = (window as any).__mobileLogRecovery;
        state.hide();
        await new Promise(resolve => setTimeout(resolve, 50));
        return new Promise<string>(resolve => {
          const root = document.getElementById('root')!;
          const observer = new MutationObserver(() => {
            const overview = root.querySelector('[data-segment="overview"]');
            if (!overview) return;
            observer.disconnect();
            resolve(overview.textContent ?? '');
          });
          observer.observe(root, { childList: true, subtree: true });
          state.show();
        });
      });
      const first = await remount();
      expect(first).toContain('ranked.test');
      expect(first).not.toContain(en.connections.loading);
      // A new core generation is another session: its first frame must not reuse the old ranking.
      await page.evaluate(() => (window as any).__mobileLogRecovery.status({ running: true, mainGeneration: 8 }));
      const overview = page.locator('[data-segment="overview"]');
      await overview.getByText(en.connections.loading, { exact: true }).first().waitFor();
      await page.waitForFunction(() => !!(window as any).__mobileLogRecovery.aggregate);
      await page.evaluate(() => (window as any).__mobileLogRecovery.aggregate({ mainGeneration: 7,
        total: 3, at: Date.now(), hosts: [{ name: 'ranked.test', count: 3 }], outbounds: [] }));
      expect(await overview.textContent()).not.toContain('ranked.test');
      const next = await remount();
      expect(next).not.toContain('ranked.test');
      expect(next).toContain(en.connections.loading);
    } finally { await page.close(); }
  });
});
