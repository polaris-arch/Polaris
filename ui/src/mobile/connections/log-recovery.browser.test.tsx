import path from 'node:path';
import { chromium, type Browser, type Page } from '@playwright/test';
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
import { installAndroidFoldLayout } from '/src/mobile/ios-layout';
import { installMobileVisibleViewport } from '/src/mobile/visible-viewport';
import { api } from '/src/ipc/api-client';
import { useAppStore } from '/src/store/app-store';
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
  immediateReady: false, immediateReconnectRows: null };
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
api.logs.setDiagnostic = enabled => new Promise(resolve => state.diagnosticWrites.push({ enabled, resolve }));
api.logs.runtimeLevel = async () => ({ level: null, reason: 'notRunning' });
api.logs.legacyInfo = async () => ({ exists: false, bytes: 0, path: '' });
api.proxy.onLifecycle = () => () => {};
api.stats.onConnectionsAggregate = () => () => {};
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
useAppStore.setState({ config: { logLevel: 'info', servers: [], subscriptions: [], dnsRules: [], trafficRules: [
  { id: 'fixture-rule', type: 'domain', values: ['existing.test'], remarks: 'Existing fixture rule', enabled: true, outbound: 'direct' },
] }, privacyMode: false });
function App() {
  const [visible, setVisible] = useState(true);
  state.hide = () => setVisible(false); state.show = () => setVisible(true);
  return visible ? <MobileShell active="connections" onSelect={() => {}} uiTheme={iosActions ? 'system' : undefined} toastHost={<MobileToaster />}>
    <MobileConnectionsScreen />
  </MobileShell> : <p>Fixture hidden</p>;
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
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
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

  async function openSearch(page: Page): Promise<void> {
    const toggle = page.locator('.mc .m-toolbar-search-toggle');
    expect(await toggle.getAttribute('aria-expanded')).toBe('false');
    expect(await page.getByRole('searchbox').count()).toBe(0);
    await toggle.click();
    await page.locator('.mc input[type="search"]:focus').waitFor();
  }

  it.each(['ios', 'android'] as const)('shows attribution only where supported on %s connections', async (platform) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?' + platform);
      const process = platform === 'android' ? 'com.example.fixture' : undefined;
      for (const [tab, feed] of [['Active', 'detail'], ['Ended', 'closed']] as const) {
        await page.getByRole('tab', { name: tab, exact: true }).click();
        await page.waitForFunction(feed => !!(window as any).__mobileLogRecovery[feed], feed);
        await page.evaluate(({ feed, process }) => {
          const at = Date.now();
          const entry = { id: 'owner-test-' + feed, chains: ['direct'], rule: 'direct',
            metadata: { host: 'connection.test', processPath: process } };
          (window as any).__mobileLogRecovery[feed]({ reset: true, generation: 1, sequence: 1, at,
            connections: feed === 'detail' ? [entry] : [{ entry, closedAt: at * 1e6 }] });
        }, { feed, process });
        await page.locator('.mc-row-main').click();
        const detail = page.locator('[data-conn-detail]');
        await detail.waitFor();
        expect.soft(await detail.getByText(en.connections.colProcess, { exact: true }).count()).toBe(process ? 1 : 0);
        if (process) expect(await detail.getByText(process, { exact: true }).isVisible()).toBe(true);
        await page.locator('.mc-row-main').click();
        await detail.waitFor({ state: 'detached' });
        await page.locator('.mc-head [data-ios-page-action="more"]').click();
        await page.getByRole('dialog', { name: 'More', exact: true }).getByRole('button', { name: /^Sort/ }).click();
        const sorting = page.getByRole('dialog', { name: en.mobileConnections.sort, exact: true });
        await sorting.waitFor();
        expect.soft(await sorting.getByRole('button', { name: en.connections.colProcess, exact: true }).count())
          .toBe(process ? 1 : 0);
        await page.keyboard.press('Escape');
        await sorting.waitFor({ state: 'detached' });
        await page.keyboard.press('Escape');
        await page.getByRole('dialog', { name: 'More', exact: true }).waitFor({ state: 'detached' });
      }
    } finally { await page.close(); }
  }, 18_000);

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
      for (const [tab, menuItem] of [['Active', 'Pause'], ['Ended', 'Sort'], ['Logs', 'Level and source']]) {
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
        const sheet = page.getByRole('dialog', { name: 'More', exact: true });
        const first = sheet.getByRole('button', { name: menuItem });
        await first.waitFor();
        await expect.poll(() => sheet.locator('.mc-sheet').evaluate(el =>
          el.parentElement!.getBoundingClientRect().bottom - el.getBoundingClientRect().bottom)).toBeCloseTo(0, 0);
        let close = await request('close', action.id);
        expect(await sheet.getByRole('button', { name: 'Cancel', exact: true }).isVisible()).toBe(true);
        expect(await present(close.id)).toBe(true);
        expect(await sheet.getByRole('button', { name: 'Cancel', exact: true }).count()).toBe(0);
        if (tab === 'Logs') {
          await first.click();
          const detail = page.getByRole('dialog', { name: menuItem, exact: true });
          await detail.waitFor();
          const detailClose = await request('close', close.id);
          expect(await present(close.id)).toBe(false);
          expect(await present(detailClose.id)).toBe(true);
          await detail.getByRole('button', { name: en.mobileActions.back, exact: true }).press('Escape');
          await detail.waitFor({ state: 'detached' });
          await sheet.waitFor();
          close = await request('close', detailClose.id);
          expect(await present(close.id)).toBe(true);
        }
        await perform(close.id, 'close');
        await sheet.waitFor({ state: 'detached' });
        action = await request('more', action.id);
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

  it.each(['Active', 'Ended'] as const)('keeps %s connection Back separate from UIKit Close', async (segment) => {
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
      const row = page.getByRole('dialog', { name: 'connection.test', exact: true });
      const rule = page.getByRole('dialog', { name: en.mobileConnections.addRule, exact: true });
      const pick = page.getByRole('dialog', { name: en.rules.pickTitle, exact: true });
      const close = { name: en.common.cancel, exact: true };
      const back = { name: en.mobileActions.back, exact: true };
      const perform = (id: string, kind: 'close' | 'collapse' = 'close') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      let previous = '';
      const presentAction = async (kind: 'close' | 'collapse' = 'close'): Promise<string> => {
        const handle = await page.waitForFunction(({ previous, kind }) => {
          const action = (window as any).__mobileLogRecovery.pageAction;
          return action?.id !== previous && action?.items.map((item: { kind: string }) => item.kind).join() === kind && action.id;
        }, { previous, kind });
        previous = await handle.jsonValue();
        expect(await page.evaluate(id => window.__polarisIosPageAction?.present(id), previous)).toBe(true);
        return previous;
      };

      const summary = page.locator('.mc-row-main');
      const details = page.locator('[data-conn-detail]');
      await summary.click();
      const collapse = await presentAction('collapse');
      expect(await page.locator('.mc-row-x:visible').count()).toBe(segment === 'Active' ? 1 : 0);
      await menu.click();
      const rowClose = await presentAction();
      await perform(collapse, 'collapse');
      expect(await row.getByRole('button', close).count()).toBe(0);
      await row.getByRole('button', { name: en.mobileConnections.addRule }).click();
      await presentAction();
      await rule.getByRole('button', { name: en.rules.addExisting }).click();
      await pick.getByRole('button', { name: /Existing fixture rule/ }).waitFor();
      const pickClose = await presentAction();
      await perform(rowClose);
      expect(await pick.isVisible()).toBe(true);
      if (segment === 'Active') {
        await pick.getByRole('button', back).press('Escape');
        await rule.waitFor();
        await presentAction();
        await rule.getByRole('button', back).click();
        await row.waitFor();
        await perform(await presentAction());
      } else {
        await perform(pickClose);
      }
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await details.waitFor();
      await perform(await presentAction('collapse'), 'collapse');
      await details.waitFor({ state: 'detached' });
      await summary.waitFor();
      await summary.click();
      const beforeChange = await presentAction('collapse');

      if (segment === 'Ended') {
        await page.setViewportSize({ width: 700, height: 850 });
        await page.evaluate(() => {
          const frame = window.__polarisIosViewport!;
          frame.value = { width: 700, height: 850, verticalBarSide: 'unspecified', isPad: false, reservedRegions: [],
            horizontalSizeClass: 'regular', verticalSizeClass: 'regular' };
          delete document.documentElement.dataset.mobileNavigationRail;
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        });
        await page.getByRole('button', { name: en.mobileConnections.collapseDetails }).click();
        await details.waitFor({ state: 'detached' });
        await perform(beforeChange, 'collapse');
        await menu.click();
        const webClose = row.getByRole('button', close);
        await webClose.waitFor();
        await page.waitForFunction(() => !(window as any).__mobileLogRecovery.pageAction);
        await webClose.click();
        await row.waitFor({ state: 'detached' });
        await page.getByRole('tab', { name: 'Overview', exact: true }).click();
        await page.waitForFunction(() => !(window as any).__mobileLogRecovery.pageAction);
      } else {
        await page.evaluate(() => (window as any).__mobileLogRecovery.detail({ reset: false, generation: 1, sequence: 2,
          at: Date.now(), connections: [], removedIds: ['fixture-row'] }));
        await summary.waitFor({ state: 'detached' });
        await page.waitForFunction(() => (window as any).__mobileLogRecovery.pageAction?.items[0]?.kind === 'more');
        await perform(beforeChange, 'collapse');
      }
    } finally { await page.close(); }
  }, 15_000);

  it('uses native log paging only for a multi-page window and restores Web paging on rotation', async () => {
    const page = await browser.newPage({ viewport: { width: 678, height: 466 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__mobile-log-recovery?ios-actions');
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      const actions = async (kinds: string, after?: string) => (await page.waitForFunction(({ kinds, after }) => {
        const action = (window as any).__mobileLogRecovery.pageAction;
        return action?.id !== after && action?.items.map((item: { kind: string }) => item.kind).join() === kinds && action;
      }, { kinds, after })).jsonValue();
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const step = (id: string, kind: 'previous' | 'next') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      const prev = page.getByRole('button', { name: en.common.previousPage, exact: true });
      const next = page.getByRole('button', { name: en.common.nextPage, exact: true });
      const one = await actions('more');
      expect(await present(one.id)).toBe(true);
      expect(await page.locator('.mc-pager').isVisible()).toBe(false);
      await hydrate(page, 0, Array.from({ length: LOG_PAGE_SIZE * 2 + 1 }, (_, i) => row(i + 1, `native paging ${i + 1}`)));
      const last = await actions('more,next,previous', one.id);
      expect(await prev.isVisible()).toBe(true);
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
      const middle = await actions('more,next,previous', last.id);
      await page.locator('[data-log-jump]').waitFor();
      expect(await present(last.id)).toBe(false);
      expect(await present(middle.id)).toBe(true);
      await step(middle.id, 'previous');
      const first = await actions('more,next,previous', middle.id);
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
      await hydrate(page, 0, Array.from({ length: LOG_PAGE_SIZE * 2 }, (_, i) => row(i + 1, `keyboard log ${i + 1}`)));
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
      const field = (await page.locator('.mc .m-toolbar-search-field').boundingBox())!;
      const tabs = (await page.getByRole('tablist').boundingBox())!;
      expect(field.y + field.height / 2).toBeCloseTo(tabs.y + tabs.height / 2);
      await keyboardHeight(keyboard);
      await expect.poll(() => readableRows('.mc-log-line'), { message: 'a complete log line fits inside both scroll clips' }).toBeGreaterThan(0);
      if (platform === 'android') expect(await dockInset()).toBe('0px');
      expect(await search.evaluate((el, keyboard) => el === document.activeElement && el.getBoundingClientRect().bottom <= keyboard, keyboard)).toBe(true);
      expect(await log.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
      const start = await log.evaluate(el => el.scrollTop);
      const box = (await log.boundingBox())!;
      await page.mouse.move(box.x + box.width / 2, box.y + 10);
      await page.mouse.wheel(0, start > 0 ? -200 : 200);
      await expect.poll(() => log.evaluate(el => el.scrollTop)).not.toBe(start);
      await page.getByRole('button', { name: 'Previous page', exact: true }).click();
      expect(await page.locator('.mc-pager-status').textContent()).not.toBe(pager);
      await page.getByRole('button', { name: 'Next page', exact: true }).click();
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
      await expect.poll(() => page.locator('.mc-row-main').count()).toBe(1);
      await page.getByRole('tab', { name: 'Ended', exact: true }).click();
      expect(await search.inputValue()).toBe('host0.test');
      await page.getByRole('tab', { name: 'Logs', exact: true }).click();
      expect(await search.inputValue()).toBe('');
      await page.getByRole('tab', { name: 'Active', exact: true }).click();
      expect(await search.inputValue()).toBe('host0.test');
    } finally { await page.close(); }
  });

  it('keeps log filters and paging usable across Android hinge layouts', async () => {
    const page = await fixture('android');
    try {
      await page.setViewportSize({ width: 1100, height: 800 });
      await page.evaluate(() => {
        document.documentElement.style.setProperty('--safe-l', '19px');
        document.documentElement.style.setProperty('--safe-r', '37px');
      });
      const rows = Array.from({ length: LOG_PAGE_SIZE * 2 + 1 }, (_, i) => row(i + 1, `fold log ${i + 1}`));
      await hydrate(page, 0, rows);
      const searchToggle = page.locator('.mc .m-toolbar-search-toggle');
      const search = page.getByRole('searchbox');
      const gutter = (edge: 'left' | 'right') => page.locator('.m-page').evaluate((el, edge) => {
        const rect = el.getBoundingClientRect();
        const style = getComputedStyle(el);
        return edge === 'left' ? rect.left + parseFloat(style.paddingLeft) : rect.right - parseFloat(style.paddingRight);
      }, edge);
      const log = page.locator('.mc-logview');
      const logEdgeHit = () => log.evaluate(el => {
        const rect = el.getBoundingClientRect();
        return document.elementFromPoint(rect.left + 2, rect.top + 8)?.closest('.mc-logview, .mc-top')?.className;
      });
      const prev = page.getByRole('button', { name: 'Previous page', exact: true });
      const next = page.getByRole('button', { name: 'Next page', exact: true });
      const fold = async (x: number, y: number, width: number, height: number, direction = 'ltr') => {
        await page.evaluate(async ({ x, y, width, height, direction }) => {
          document.documentElement.dir = direction;
          window.__polarisAndroidViewport = { sequence: (window.__polarisAndroidViewport?.sequence ?? 0) + 1,
            value: { width: innerWidth, height: innerHeight, verticalBarSide: 'unspecified',
              reservedRegions: width || height ? [{ kind: 'division', x, y, width, height, orientation: x ? 'vertical' : 'horizontal' }] : [] } };
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        }, { x, y, width, height, direction });
      };
      await fold(526, 0, 48, 800);
      const header = page.locator('.mc-top');
      const more = header.getByRole('button', { name: 'More', exact: true });
      const panel = page.locator('.mc-sheet');
      const checkMenu = async (pane: 'left' | 'right' | 'upper') => {
        await more.click();
        if (pane !== 'upper') await page.locator('.mc-sheet[data-ios-reserved-adjusted]').waitFor();
        const geometry = await panel.evaluate(el => {
          const { left, right, bottom } = el.getBoundingClientRect();
          return { left, right, bottom, bottomGap: el.parentElement!.getBoundingClientRect().bottom - bottom };
        });
        expect(geometry.bottomGap).toBeCloseTo(0, 0);
        if (pane === 'left') expect(geometry.right).toBeLessThanOrEqual(526);
        if (pane === 'right') expect(geometry.left).toBeGreaterThanOrEqual(574);
        if (pane === 'upper') expect(geometry.bottom).toBeLessThanOrEqual(376);
        await panel.getByRole('button', { name: 'Cancel', exact: true }).click();
      };
      await checkMenu('left');
      const tabs = page.getByRole('tablist');
      expect((await header.boundingBox())!.x).toBeCloseTo(await gutter('left'));
      const icon = (await searchToggle.boundingBox())!;
      const tabBar = (await tabs.boundingBox())!;
      expect(icon.x).toBeGreaterThanOrEqual(tabBar.x + tabBar.width);
      expect(icon.y + icon.height / 2).toBeCloseTo(tabBar.y + tabBar.height / 2);
      expect(await log.evaluate(el => el.getBoundingClientRect().right)).toBeCloseTo(await gutter('right'));
      expect((await log.boundingBox())!.x).toBeGreaterThanOrEqual(574);
      expect(await logEdgeHit()).toBe('mc-logview');
      expect(await page.locator('.mc-live-dot.on').count()).toBe(1);
      await openSearch(page);
      expect((await search.boundingBox())!.width).toBeGreaterThan(icon.width);
      expect(await search.evaluate(el => el.getBoundingClientRect().right)).toBeLessThanOrEqual(526);
      await search.fill('fold log');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 1);
      await page.evaluate(rows => (window as any).__mobileLogRecovery.searches[0].resolve(rows), rows);
      await prev.click();
      const held = await page.locator('.mc-pager-status').textContent();
      const node = await log.elementHandle();
      await fold(526, 0, 48, 800, 'rtl');
      await checkMenu('right');
      expect(await header.evaluate(el => el.getBoundingClientRect().right)).toBeCloseTo(await gutter('right'));
      expect((await log.boundingBox())!.x).toBeCloseTo(await gutter('left'));
      expect((await search.boundingBox())!.x).toBeGreaterThanOrEqual(574);
      expect(await log.evaluate(el => el.getBoundingClientRect().right)).toBeLessThanOrEqual(526);
      await fold(1000, 0, 48, 800, 'rtl');
      for (const control of [search, log, prev, next]) {
        expect(await control.evaluate(el => el.getBoundingClientRect().right)).toBeLessThanOrEqual(1000);
      }
      expect(await search.inputValue()).toBe('fold log');
      expect(await page.locator('.mc-pager-status').textContent()).toBe(held);
      expect(await log.evaluate((el, node) => el === node, node)).toBe(true);
      expect(await page.locator('.mc-live-dot.off').count()).toBe(1);
      await fold(0, 376, 1100, 48);
      await checkMenu('upper');
      await next.click();
      expect(await next.isDisabled()).toBe(true);
      await prev.click();
      expect(await page.locator('.mc-pager-status').textContent()).toBe(held);
      await page.setViewportSize({ width: 390, height: 844 });
      await fold(0, 0, 0, 0);
      expect(await search.inputValue()).toBe('fold log');
      const portraitControl = (await searchToggle.boundingBox())!;
      const portraitInput = (await search.boundingBox())!;
      expect(portraitInput.y - (portraitControl.y + portraitControl.height)).toBeCloseTo(6);
      expect(await page.locator('.mc-pager-status').textContent()).toBe(held);
      expect(await log.evaluate((el, node) => el === node, node)).toBe(true);
    } finally { await page.close(); }
  });

  it('shows the specific diagnostic toggle result only after the session reply', async () => {
    const page = await fixture();
    try {
      await page.getByRole('button', { name: 'More', exact: true }).click();
      expect(await page.locator('.mc-sheet').evaluate(el =>
        el.parentElement!.getBoundingClientRect().bottom - el.getBoundingClientRect().bottom)).toBeCloseTo(0, 0);
      const toggle = page.getByRole('button', { name: /Diagnostic mode/ });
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
      expect(landscape).toEqual({ bottomGap: 0, centerDelta: 0, scrollable: true });
      await panel.getByRole('button', { name: new RegExp(en.mobileConnections.logs.filter) }).press('Enter');
      await panel.getByRole('button', { name: en.mobileActions.back, exact: true }).press('Enter');
      await toggle.waitFor();
    } finally {
      await page.close();
    }
  });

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
      await page.getByRole('button', { name: 'Previous page', exact: true }).click();
      await page.getByText('earlier record 0', { exact: true }).waitFor();
    } finally { await page.close(); }
  });

  it('keeps paused records frozen through failure and retry, merging history and pending ids once', async () => {
    const page = await fixture();
    try {
      await hydrate(page, 0, [row(1, 'frozen first')]);
      await page.getByRole('button', { name: 'More', exact: true }).click();
      await page.locator('.mc-sheet-item').filter({ hasText: 'Auto-scroll' }).click();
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
      const rows = Array.from({ length: 500 }, (_, index) =>
        row(index + 1, index === 120 ? `matching 121 ${'fixture-segment/'.repeat(20)}` : `matching ${index + 1}`));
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
      const pager = (await page.locator('[data-pager]').boundingBox())!;
      const viewport = (await page.locator('.m-screen-viewport').boundingBox())!;
      const padding = await page.locator('.m-page').evaluate(el => parseFloat(getComputedStyle(el).paddingBottom));
      expect(pager.y + pager.height).toBeCloseTo(viewport.y + viewport.height - padding);
      await page.evaluate(() => (window as any).__mobileLogRecovery.setLanguage('en-US'));
      await openSearch(page);
      const search = page.locator('[data-conn-search] input');
      await search.fill('matching');
      await page.waitForFunction(() => (window as any).__mobileLogRecovery.searches.length === 1);
      await page.evaluate(rows => (window as any).__mobileLogRecovery.searches[0].resolve(rows), rows);
      await page.getByText('481–500 of 500', { exact: true }).waitFor();
      await page.getByRole('button', { name: 'Previous page', exact: true }).click();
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
      const search = page.locator('[data-conn-search] input');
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
      const search = page.locator('[data-conn-search] input');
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
});
