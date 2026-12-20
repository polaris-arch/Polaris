import { chromium, type Browser } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { DIRECT_SERVER_ID } from '../../domain/direct-selection';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { api } from '/src/ipc';
import { useAppStore } from '/src/store/app-store';
import { MobileNodesScreen } from '/src/mobile/nodes/MobileNodesScreen';
import { useMobileNodeDeletion } from '/src/mobile/nodes/node-deletion';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { FloatingActionDock } from '/src/shared/FloatingActions';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { useMobileFormStore } from '/src/mobile/forms/form-store';
import meshFixture from '/src/contracts/mesh-route-report.fixture.json';
import { configBaseVersion } from '/src/lib/staged-config';
import { i18nReady } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/styles/materials.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/nodes/nodes.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
await i18nReady;
const params = new URLSearchParams(location.search);
const mode = params.get('mode');
const node = { id: 'node-a', name: '测试节点', protocol: 'vless', address: '198.51.100.7', port: 443 };
const warp = { id: 'warp-1', name: 'WARP', protocol: 'wireguard', address: 'engage.cloudflareclient.com', port: 2408 };
const tailscale = { id: 'ts-1', name: 'Tailscale', protocol: 'tailscale', address: '', port: 0, tailscaleSettings: {} };
const test = window.__nodeToastTest = { failCopy: true, writes: [], opened: 0, deleted: 0, switched: [], hotOnlyDeletes: 0, meshReads: 0 };
test.speedTests = 0;
api.server.speedTest = async () => { test.speedTests++; throw Error("blocked speed test executed"); };
test.entries = () => useStagedConfigStore.getState().entries;
test.forms = () => useMobileFormStore.getState().stack.map(form => ({kind: form.kind, serverId: form.serverId}));
test.selected = () => useAppStore.getState().selectedServerId;
Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
  writeText: async text => { if (test.failCopy) throw Error('clipboard denied'); test.writes.push(text); },
} });
api.server.generateUrl = async () => {
  if (mode === 'unsupported-copy') throw Error('no share link grammar');
  if (test.pauseCopy) await new Promise(resolve => { test.finishCopy = resolve; });
  return 'vless://example';
};
api.server.delete = async () => { test.deleted++; };
api.config.meshRouteReport = async () => { test.meshReads++; return test.meshReport ?? null; };
test.projectStatus = (meshRouteSourceRevision, uptime = 0, mainGeneration = 1) => useAppStore.getState().setProxyStatus({
  running: true, mainGeneration, meshRouteSourceRevision, uptime,
});
api.server.tailscaleStateExists = async ids => {
  if (mode === 'ts-account-unknown') throw Error('state unavailable');
  return { [ids[0]]: mode === 'ts-account-existing' };
};
const server = mode?.startsWith('warp') ? warp : mode?.startsWith('ts-') ? tailscale : node;
const groupsFixture = mode === 'subscription-tabs';
if (groupsFixture) api.server.identityConflicts = async () => ({ version: 'fixture', groups: [] });
const responsive = mode === 'responsive-view' || groupsFixture;
const subscriptions = groupsFixture ? Array.from({ length: 9 }, (_, i) => ({
  id: 'sub-' + i, name: i === 2 ? 'A long subscription name for overflow' : 'Plan ' + (i+1),
  url: 'https://example.test/sub-' + i, enabled: true,
})) : [];
if (groupsFixture) document.documentElement.dir = new URLSearchParams(location.search).get('dir') || 'ltr';
const long = Number(new URLSearchParams(location.search).get('nodes'));
const servers = responsive ? Array.from({ length: long || 44 }, (_, i) => ({
  ...node, id: 'node-' + i, name: 'Fixture ' + i + ' · ' + 'LongNodeNameWithoutSpaces'.repeat(4),
})) : [server];
const saved = { servers, subscriptions, selectedServerId: long ? 'node-' + (long - 100) : ${JSON.stringify(DIRECT_SERVER_ID)} };
const meshMode = mode === 'ts-mesh-report';
useAppStore.setState({ servers: saved.servers, config: saved,
  invalidNodes: [], proxyStatus: { running: mode?.startsWith('warp') === true || mode?.startsWith('ts-') === true,
    ...(meshMode ? { mainGeneration: 1 } : {}) },
  switchServer: async id => { test.switched.push(id); return { status: mode === 'ts-restarting' ? 'restarting' : 'applied' }; } });
if (meshMode) {
  const pending = { added: [], modified: [], removed: [], restartDeferred: true };
  useAppStore.setState({ config: { ...saved, mixedPort: 10809 }, pendingChanges: pending });
  test.meshReport = {
    ...meshFixture,
    matchingSavedConfigVersion: null, totalCandidateCount: 1,
    snapshot: {
      ...meshFixture.snapshot, scope: 'applied', configSource: 'running',
      configVersion: configBaseVersion({ ...saved, mixedPort: 10808 }),
      runGeneration: 1, loadEvidence: 'runtimeCommitted',
      candidates: [{ ...meshFixture.snapshot.candidates[0], serverId: server.id }],
    },
    results: [{ ...meshFixture.results[0], serverId: server.id }],
  };
  test.advanceReport = (runGeneration) => {
    test.meshReport = { ...test.meshReport, snapshot: { ...test.meshReport.snapshot, runGeneration } };
  };
  test.replaceNode = () => {
    const replacement = { ...server, name: '替换节点', tailscaleSettings: { controlUrl: 'https://replacement.example' } };
    useAppStore.setState({ servers: [replacement], config: { ...saved, mixedPort: 10809, servers: [replacement] },
      pendingChanges: { ...pending, modified: [server.id] } });
  };
}
const staged = mode === 'warp-staged' || mode === 'warp-staged-retry';
useStagedConfigStore.setState({ enabled: staged, entries: [] });
if (staged) {
  useStagedConfigStore.getState().hydrate(saved);
  api.config.get = async () => saved;
  api.config.save = async (config, _deferRestart, _baseVersion, _autoApply, hotOnly) => {
    if (hotOnly !== true || config.servers.some(server => server.id === warp.id)) throw Error('unexpected WARP deletion candidate');
    test.hotOnlyDeletes++;
    if (mode === 'warp-staged-retry') {
      if (test.hotOnlyDeletes === 1) return { status: 'retryable' };
      await new Promise(resolve => { test.finishRetry = resolve; });
    }
    return { status: 'needsManual' };
  };
}
function WarpDeleteHarness() {
  const deletion = useMobileNodeDeletion({
    t: key => key,
    clearNotice: () => {},
    runWrite: async op => { await op(); },
    confirm: payload => { queueMicrotask(payload.onConfirm); return 'confirm'; },
    dismiss: () => {},
    exitBatch: () => {},
  });
  return <button onClick={() => deletion.removeWarpNode(warp, {
    title: '重新注册', message: '先删除', okText: '已注销',
    afterDelete: () => { test.opened++; },
  })}>重新注册 WARP</button>;
}
function ResponsiveNodesHarness() {
  const [dock, setDock] = React.useState(null);
  return <div className="m-shell" data-navigation="visible">
    <div className="m-screen-viewport"><div className="m-scroll">
      <div className="m-page"><FloatingActionDock.Provider value={dock}><MobileNodesScreen /></FloatingActionDock.Provider></div>
    </div></div>
    {params.has('dock') && <div className="m-dock"><div ref={setDock} className="floating-action-dock" /></div>}
  </div>;
}
createRoot(document.getElementById('root')).render(<main className="mobile-root">
  {responsive ? <ResponsiveNodesHarness /> : mode?.startsWith('warp') ? <WarpDeleteHarness /> : <MobileNodesScreen />}
  <div className="m-dock" style={{ position: 'fixed', inset: 'auto 0 0' }}><MobileToaster /></div>
</main>);
`;

let server: ViteDevServer;
let browser: Browser;
let origin: string;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile node copy completion receipt', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'nodes-toast-browser-fixture',
      resolveId(id) { if (id === '/nodes-toast-fixture.tsx') return id; },
      load(id) { if (id === '/nodes-toast-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__nodes-toast', async (_req, res) => {
        const html = await vite.transformIndexHtml('/__nodes-toast', '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/nodes-toast-fixture.tsx"></script></html>');
        res.setHeader('Content-Type', 'text/html'); res.end(html);
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (typeof address !== 'object' || !address) throw Error('Vite did not bind');
    origin = `http://127.0.0.1:${address.port}`;
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  it('explains disabled node speed tests on touch/keyboard and never starts a test', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN', hasTouch: true });
    page.setDefaultTimeout(8_000);
    try {
      await page.goto(origin + '/__nodes-toast');
      const all = page.locator('.mn-test-all');
      const visible = page.locator('.mn-toolbar [data-disabled-reason]');
      const card = page.locator('.m-info-layer');
      await all.waitFor();
      expect(await all.getAttribute('data-disabled-reason')).toBe('');
      const reason = await all.getAttribute('aria-description');
      expect(reason).toBeTruthy();
      expect(await page.locator('.mn').innerText()).not.toContain(reason);
      for (const control of [all, visible]) {
        if (control === all) await control.tap();
        else { await control.focus(); await control.press('Enter'); }
        await card.waitFor();
        expect(await card.innerText()).toContain(reason);
        await page.keyboard.press('Escape');
        await card.waitFor({ state: 'detached' });
        expect(await control.evaluate(el => el === document.activeElement)).toBe(true);
      }
      expect(await page.evaluate(() => (window as any).__nodeToastTest.speedTests)).toBe(0);
    } finally {
      await page.close();
    }
  });

  it('does not put the eligible speed-test scope in the visible toolbar', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(origin + '/__nodes-toast');
      await page.locator('.mn-toolbar').waitFor();
      await page.evaluate(() => (window as any).__nodeToastTest.projectStatus(1));
      const visible = page.locator('.mn-toolbar .mn-tool-icon[aria-description]');
      await expect.poll(() => visible.getAttribute('aria-description')).toBe('测速当前筛选后可见的节点');
      expect(await page.locator('.mn-top').innerText()).not.toContain('测速当前筛选后可见的节点');
      expect(await page.locator('#mn-visible-description').count()).toBe(0);
      expect(await visible.getAttribute('data-disabled-reason')).toBeNull();
    } finally { await page.close(); }
  });

  it.each([[320, 'ltr'], [390, 'ltr'], [390, 'rtl']] as const)(
    'keeps search and filters inline and makes every subscription reachable at %spx %s',
    async (width, direction) => {
      const page = await browser.newPage({ viewport: { width, height: 844 }, hasTouch: width === 390, locale: 'en-US' });
      page.setDefaultTimeout(8000);
      try {
        await page.goto(`${origin}/__nodes-toast?mode=subscription-tabs&dir=${direction}`);
        const nav = page.locator('.mn-segs');
        const search = page.locator('.mn-toolbar .m-toolbar-search-toggle');
        const filter = page.locator('.mn-toolbar button.mn-toolbar-select').first();
        const previous = page.locator('.mn-group-step').first();
        const next = page.locator('.mn-group-next');
        const offset = () => nav.evaluate(el => el.scrollLeft);
        await next.waitFor();
        expect(await previous.isHidden()).toBe(true);
        expect(await nav.locator('.mn-seg').count()).toBe(12);
        expect((await nav.boundingBox())!.y).toBeLessThan((await search.boundingBox())!.y);
        for (const control of [filter, search]) {
          const box = (await control.boundingBox())!;
          const row = (await search.boundingBox())!;
          expect(Math.abs(box.y + box.height / 2 - row.y - row.height / 2)).toBeLessThan(2);
        }
        expect(await page.locator('.mn-toolbar .m-toolbar-search-field').count()).toBe(0);

        for (let i = 0; i < 24 && await next.isEnabled(); i++) {
          const before = await offset();
          await next.press('Enter');
          await expect.poll(offset).not.toBe(before);
          await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
        }
        expect(await next.isHidden()).toBe(true);
        expect(await previous.isEnabled()).toBe(true);
        const last = nav.locator(':scope > .mn-seg').last();
        expect(await last.innerText()).toContain('Plan 9');
        expect(await last.evaluate(el => el === document.activeElement)).toBe(true);
        const bounds = (await nav.boundingBox())!;
        const tab = (await last.boundingBox())!;
        expect(tab.x).toBeGreaterThanOrEqual(bounds.x - 1);
        expect(tab.x + tab.width).toBeLessThanOrEqual(bounds.x + bounds.width + 1);
        await last.click();
        expect(await last.getAttribute('aria-current')).toBe('true');
        expect(await page.getByRole('group', { name: 'Plan 9' }).isVisible()).toBe(true);

        const end = await offset();
        await previous.press('Enter');
        await expect.poll(offset).not.toBe(end);
        expect(Math.abs(await offset())).toBeLessThan(Math.abs(end));
        for (let i = 0; i < 24 && await previous.isEnabled(); i++) {
          const before = await offset();
          await previous.press('Enter');
          await expect.poll(offset).not.toBe(before);
        }
        expect(await previous.isHidden()).toBe(true);
        const first = nav.locator(':scope > .mn-seg').first();
        expect(await first.evaluate(el => el === document.activeElement)).toBe(true);
        if (width === 390) {
          const startOffset = await offset();
          const track = (await nav.boundingBox())!;
          const y = Math.round(track.y + track.height / 2);
          const start = direction === 'rtl' ? .25 : .75;
          const end = 1 - start;
          const cdp = await page.context().newCDPSession(page);
          try {
            const pointer = (fraction: number) => [{ x: Math.round(track.x + track.width * fraction), y }];
            await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: pointer(start) });
            for (let i = 1; i <= 6; i++) await cdp.send('Input.dispatchTouchEvent',
              { type: 'touchMove', touchPoints: pointer(start + (end - start) * i / 6) });
            await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
            await expect.poll(offset).not.toBe(startOffset);
          } finally { await cdp.detach(); }
        }
        await search.click();
        const input = page.locator('.mn-toolbar .m-toolbar-search-field input');
        expect(await input.isVisible()).toBe(true);
        expect((await input.boundingBox())!.y).toBeCloseTo((await search.boundingBox())!.y, 0);
      } finally { await page.close(); }
    },
    15_000,
  );

  it('removes the empty status carrier and restores the populated node layout', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 760 }, locale: 'en-US' });
    try {
      await page.goto(`${origin}/__nodes-toast?mode=subscription-tabs`);
      const tabs = page.locator('.mn-segs');
      const self = tabs.locator('.mn-seg').nth(1);
      const mesh = tabs.locator('.mn-seg').nth(2);
      const list = page.locator('.mn-list[role=list]');
      await self.click();
      await list.waitFor();
      const before = await list.boundingBox();
      const count = await list.locator('.mn-row').count();
      expect(count).toBeGreaterThan(0);
      for (let round = 0; round < 3; round++) {
        await mesh.click();
        await page.locator('.mn-empty').waitFor();
        expect(await page.locator('.mn-status-only').isVisible()).toBe(false);
        expect(await list.count()).toBe(0);
        await self.click();
        await list.waitFor();
        expect(await list.boundingBox()).toEqual(before);
        expect(await list.locator('.mn-row').count()).toBe(count);
        expect(await page.locator('.mn-empty').count()).toBe(0);
      }
    } finally { await page.close(); }
  });

  it.each([390, 1120])('renders only the rows near the screen of a long list at %i px', async (width) => {
    const page = await browser.newPage({ viewport: { width, height: 720 }, locale: 'en-US' });
    page.setDefaultTimeout(4_000);
    try {
      await page.goto(`${origin}/__nodes-toast?mode=responsive-view&dock&nodes=1000`);
      const rows = page.locator('.mn-row');
      await rows.first().waitFor();
      const scroller = page.locator('.m-scroll');
      const read = () => scroller.evaluate(element => {
        const view = element.getBoundingClientRect();
        const list = element.querySelector('.mn-list[role=list]')!;
        const boxes = [...list.querySelectorAll('.mn-row')].map(row => row.getBoundingClientRect());
        const seen = list.getBoundingClientRect();
        const status = list.querySelector('.mn-list-status')!.getBoundingClientRect();
        return { count: boxes.length, height: element.scrollHeight,
          covered: Math.min(...boxes.map(box => box.top)) <= Math.max(view.top, status.bottom + 12) + 1 &&
            Math.max(...boxes.map(box => box.bottom)) >= Math.min(view.bottom, seen.bottom) - 1 };
      });
      const { height } = await read();
      for (const part of [0.1, 0.5, 1, 0.9, 0.3, 0]) {
        await scroller.evaluate((element, to) => { element.scrollTo({ top: element.scrollHeight * to, behavior: 'instant' }); }, part);
        await expect.poll(async () => (await read()).covered).toBe(true);
        const now = await read();
        expect(now.count).toBeLessThan(150);
        expect(Math.abs(now.height - height)).toBeLessThan(height * 0.02);
      }
      // Locate reaches a node whose row is not rendered.
      expect(await page.locator('.mn-row.cur').count()).toBe(0);
      await page.locator('.m-dock .floating-actions-trigger').click();
      await page.locator('.mn-act-locate').click();
      await expect.poll(() => page.locator('.mn-row.cur .mn-row-main').evaluate(row => {
        const box = row.getBoundingClientRect();
        return row === document.activeElement && box.top > 0 && box.bottom < innerHeight;
      })).toBe(true);
      // Going up from there brings rows in above without moving the ones on screen.
      for (let step = 0; step < 12; step++) {
        const moved = await scroller.evaluate(async element => {
          const view = element.getBoundingClientRect();
          const row = [...element.querySelectorAll('.mn-row')].find(each => each.getBoundingClientRect().top > view.top + 250)!;
          const before = row.getBoundingClientRect().top;
          element.scrollBy({ top: -200, behavior: 'instant' });
          await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
          return row.getBoundingClientRect().top - before;
        });
        expect(moved).toBeCloseTo(200, 0);
      }
    } finally { await page.close(); }
  }, 20_000);

  it('switches the same rows using available content width and remembers the explicit view', async () => {
    const page = await browser.newPage({ viewport: { width: 1120, height: 720 }, locale: 'en-US' });
    page.setDefaultTimeout(4_000);
    try {
      await page.goto(`${origin}/__nodes-toast?mode=responsive-view&dock`);
      const rows = page.locator('.mn-row');
      await rows.first().waitFor();
      const cards = page.locator('.m-view-switch button').first();
      const list = page.locator('.m-view-switch button').last();
      const setWidth = (width: number) => page.locator('.mn').evaluate((section, value) => {
        section.style.width = `${value}px`;
      }, width);
      const layout = () => page.locator('.mn-list[role=list]').evaluate((el) => getComputedStyle(el).display);
      const storedView = () => page.evaluate(() => localStorage.getItem('polaris.nodeViewMode'));
      await expect.poll(layout).toBe('grid');
      expect(await cards.getAttribute('aria-pressed')).toBe('true');
      expect(await storedView()).toBeNull();
      // 610px still has room for two 15em cards plus the gap.
      await setWidth(610);
      await expect.poll(() => page.locator('.mn-card-grid').getAttribute('data-node-card-columns')).toBe('2');
      await setWidth(760);
      await expect.poll(() => page.locator('.mn-card-grid').getAttribute('data-node-card-columns')).toBe('3');
      // Which rows are rendered depends on the scroll position, so they are found by name.
      const named = (index: number) => rows.filter({ hasText: `Fixture ${index} ·` });
      const anchored = named(21); // the first of its line at three columns
      const offset = (node = anchored) => node.evaluate((row) => {
        const viewport = row.closest('.m-scroll')!.getBoundingClientRect();
        const header = document.querySelector('.mn-top')!.getBoundingClientRect();
        return row.getBoundingClientRect().top - Math.max(viewport.top, header.bottom);
      });
      const scrollRowToTop = (node: typeof anchored) => node.evaluate(async (row) => {
        const scroller = row.closest('.m-scroll')!;
        const top = scroller.getBoundingClientRect().top;
        const delta = row.getBoundingClientRect().top - top - 4;
        const scrolled = new Promise(resolve => scroller.addEventListener('scroll', resolve, { once: true }));
        scroller.scrollBy({ top: delta, behavior: 'instant' });
        await scrolled;
      });
      await scrollRowToTop(anchored);
      const before = await offset();
      expect(before).toBeGreaterThan(0);
      expect(before).toBeLessThan(8);
      await setWidth(470);
      await expect.poll(layout).toBe('block');
      await expect.poll(() => offset()).toBeCloseTo(before, 0);
      expect(await cards.count()).toBe(0);
      expect(await storedView()).toBeNull();
      await setWidth(760);
      await expect.poll(layout).toBe('grid');
      await expect.poll(() => offset()).toBeCloseTo(before, 0);

      const scroller = page.locator('.m-scroll');
      await scroller.hover();
      const oldScroll = await scroller.evaluate(el => el.scrollTop);
      await page.mouse.wheel(0, 200);
      await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeGreaterThan(oldScroll + 100);
      const firstFullyVisible = await rows.evaluateAll(nodes => {
        const viewport = nodes[0]!.closest('.m-scroll')!.getBoundingClientRect();
        const header = document.querySelector('.mn-top')!.getBoundingClientRect();
        const edge = Math.max(viewport.top, header.bottom);
        return Number(/Fixture (\d+)/.exec(nodes.find(node => node.getBoundingClientRect().top >= edge)!.textContent!)![1]);
      });
      expect(firstFullyVisible).toBeGreaterThan(21);
      const manuallyAnchored = named(firstFullyVisible);
      const afterUserScroll = await offset(manuallyAnchored);
      const launcher = page.locator('.m-dock .floating-actions-trigger');
      await launcher.click();
      expect(await launcher.getAttribute('aria-expanded')).toBe('true');
      await list.click();
      await expect.poll(layout).toBe('block');
      await expect.poll(() => offset(manuallyAnchored)).toBeCloseTo(afterUserScroll, 0);
      expect(await list.getAttribute('aria-pressed')).toBe('true');
      await setWidth(470);
      await expect.poll(() => list.count()).toBe(0);
      await setWidth(760);
      await expect.poll(() => list.getAttribute('aria-pressed')).toBe('true');
      expect(await storedView()).toBe('list');
      // The saved view survives a fresh entry with the inline toolbar fallback.
      await page.goto(`${origin}/__nodes-toast?mode=responsive-view`);
      await rows.first().waitFor();
      await expect.poll(() => list.getAttribute('aria-pressed')).toBe('true');
      await cards.click();
      await rows.first().locator('.mn-row-more').click();
      await page.getByRole('dialog').locator('.mn-sheet-close').click();
      await page.getByRole('dialog').waitFor({ state: 'hidden' });
      const openSearch = page.getByRole('button', { name: 'Search', exact: true });
      const closeSearch = page.getByRole('button', { name: 'Close search', exact: true });
      const search = page.getByRole('searchbox', { name: 'Search', exact: true });
      expect(await search.count()).toBe(0);
      await openSearch.click();
      await expect.poll(() => search.evaluate(input => input === document.activeElement)).toBe(true);
      expect((await closeSearch.boundingBox())!.width).toBeGreaterThanOrEqual(44);
      expect((await search.boundingBox())!.height).toBeGreaterThanOrEqual(44);
      // Search stays in the action strip with the differently sized controls on the same row.
      const searchSharesToolbarRow = async () => {
        expect(await search.evaluate(input => input.closest('.mn-toolbar-actions')?.contains(input))).toBe(true);
        // Read both in one frame: the list may still be scrolling.
        expect(await closeSearch.evaluate((close, input) => {
          const [a, b] = [close, input!].map(element => element.getBoundingClientRect());
          return Math.abs((a.top + a.bottom) / 2 - (b.top + b.bottom) / 2);
        }, await search.elementHandle())).toBeLessThan(5);
      };
      await searchSharesToolbarRow();
      const filteredOut = rows.filter({ hasText: 'Fixture 10' }).first();
      await scrollRowToTop(filteredOut);
      await search.fill('Fixture 2');
      await filteredOut.waitFor({ state: 'detached' });
      await setWidth(320);
      await expect.poll(layout).toBe('block');
      await searchSharesToolbarRow();
      expect(await search.evaluate((input) => input === document.activeElement)).toBe(true);
      expect(await search.inputValue()).toBe('Fixture 2');
      expect(await rows.count()).toBe(11);
      await page.getByRole('button', { name: 'Multi-Select', exact: true }).click();
      const choice = rows.first().locator('.mn-row-main');
      await choice.click();
      await setWidth(760);
      await expect.poll(layout).toBe('grid');
      expect(await choice.getAttribute('aria-pressed')).toBe('true');
      await search.press('Escape');
      await search.waitFor({ state: 'detached' });
      expect(await openSearch.evaluate(button => button === document.activeElement)).toBe(true);
      expect(await rows.count()).toBeGreaterThan(12);
      await scroller.evaluate(el => el.scrollTo({ top: 0, behavior: 'instant' }));
      await setWidth(470);
      await expect.poll(layout).toBe('block');
      expect(await scroller.evaluate(el => el.scrollTop)).toBe(0);
      await setWidth(760);
      await expect.poll(layout).toBe('grid');
      expect(await scroller.evaluate(el => el.scrollTop)).toBe(0);
    } finally {
      await page.close();
    }
  }, 15_000);

  it.each([
    { width: 390, height: 844, theme: 'light' },
    { width: 844, height: 390, theme: 'dark' },
  ])('covers the Android node details and action backdrop at $width px in $theme', async ({ width, height, theme }) => {
    const page = await browser.newPage({ viewport: { width, height }, locale: 'zh-CN', hasTouch: true });
    page.setDefaultTimeout(8_000);
    try {
      await page.goto(`${origin}/__nodes-toast?mode=ts-mesh-report`);
      await page.evaluate(({ theme }) => {
        document.documentElement.dataset.mobileOs = 'android';
        document.documentElement.dataset.theme = theme;
        document.documentElement.style.setProperty('--safe-t', '24px');
        document.documentElement.style.setProperty('--safe-b', '24px');
      }, { theme });
      await page.locator('.mn-seg').filter({ hasText: '组网' }).click();
      const select = page.locator('button.mn-toolbar-select').first();
      await select.tap();
      const picker = page.locator('.m-select-layer');
      const pickerPaint = await picker.evaluate(el => getComputedStyle(el).backgroundColor);
      await page.mouse.click(width / 2, 2);
      await picker.waitFor({ state: 'detached' });
      for (const [trigger, scrim] of [
        [page.getByRole('button', { name: '查看Tailscale说明' }), '.m-info-layer .m-form-scrim'],
        [page.locator('.mn-row-more'), '.mn-sheet-scrim'],
      ] as const) {
        await trigger.tap();
        const backdrop = page.locator(scrim);
        await backdrop.waitFor();
        const hit = await backdrop.evaluate((el) => {
          const bounds = el.getBoundingClientRect();
          const owner = el.parentElement!.getBoundingClientRect();
          return {
            spansLayer: ['left', 'top', 'right', 'bottom'].every((edge) =>
              Math.abs(bounds[edge as 'left' | 'top' | 'right' | 'bottom'] - owner[edge as 'left' | 'top' | 'right' | 'bottom']) < 1),
            topHit: document.elementFromPoint(owner.left + owner.width / 2, owner.top + 2) === el,
            paint: getComputedStyle(el).backgroundColor,
            top: owner.top,
            panelTop: el.nextElementSibling!.getBoundingClientRect().top,
          };
        });
        expect(hit.spansLayer).toBe(true);
        expect(hit.panelTop - hit.top, JSON.stringify({ scrim, hit })).toBeGreaterThanOrEqual(height * 0.15);
        expect(hit.topHit, JSON.stringify({ scrim, hit })).toBe(true);
        expect(hit.paint).toMatch(/^rgba/);
        expect(hit.paint).toBe(pickerPaint);
        await page.mouse.click(width / 2, 2);
        await backdrop.waitFor({ state: 'detached' });
        await expect.poll(() => trigger.evaluate(el => document.activeElement === el)).toBe(true);
      }
    } finally { await page.close(); }
  }, 15_000);

  it('shows verified running evidence across an unrelated pending edit and refreshes on evidence or generation changes', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__nodes-toast?mode=ts-mesh-report`);
      await page.locator('.mn-seg').filter({ hasText: '组网' }).click();
      const summary = page.locator('.mn-route-summary');
      await expect.poll(() => summary.textContent()).toBe('网段 · 运行配置已核实');
      const details = page.getByRole('button', { name: '查看Tailscale说明' });
      await details.click();
      const report = page.locator('[data-mesh-route-scope="unmatchedConfig"]');
      await report.waitFor();
      expect(await report.locator('.diagnostic-fields .diagnostic-row').count()).toBe(2);
      expect(await report.locator('.diagnostic-status').getAttribute('data-tone')).toBe('neutral');
      expect(await report.evaluate(panel => panel.scrollWidth <= panel.clientWidth + 1)).toBe(true);
      await report.getByText('ts-1', { exact: true }).click();
      await report.getByText(/运行配置报告的结果/).waitFor();
      await page.keyboard.press('Escape');
      await expect.poll(() => details.evaluate((element) => document.activeElement === element)).toBe(true);
      const reads = () => page.evaluate(() => (window as any).__nodeToastTest?.meshReads);
      await expect.poll(reads).toBe(1);
      await page.evaluate(() => (window as any).__nodeToastTest.projectStatus(undefined, 1));
      await page.evaluate(() => (window as any).__nodeToastTest.projectStatus(2));
      await expect.poll(reads).toBe(2);
      await page.evaluate(() => (window as any).__nodeToastTest.projectStatus(2, 2));
      await page.evaluate(() => (window as any).__nodeToastTest.projectStatus(4));
      await expect.poll(reads).toBe(3);
      await page.evaluate(() => (window as any).__nodeToastTest.projectStatus(4, 0, 2));
      await expect.poll(reads).toBe(4);
      await expect.poll(() => summary.textContent()).toBe('网段 · 归属待确认');
      await page.evaluate(() => {
        const test = (window as any).__nodeToastTest;
        test.advanceReport(2);
        test.projectStatus(6, 0, 2);
      });
      await expect.poll(reads).toBe(5);
      await expect.poll(() => summary.textContent()).toBe('网段 · 运行配置已核实');
      await page.evaluate(() => (window as any).__nodeToastTest.replaceNode());
      await expect.poll(reads).toBe(6);
      await expect.poll(() => summary.textContent()).toBe('网段 · 归属待确认');
    } finally {
      await page.close();
    }
  });

  it('copy keeps its label during a pending operation and uses only Toast for the result', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__nodes-toast`);
      await page.getByRole('button', { name: /测试节点.*更多/ }).click();
      await page.evaluate(() => { (window as any).__nodeToastTest.pauseCopy = true; });
      const dialog = page.getByRole('dialog');
      const copy = dialog.getByRole('button', { name: '复制链接', exact: true });
      await copy.click();
      await page.waitForFunction(() => typeof (window as any).__nodeToastTest.finishCopy === 'function');
      expect(await copy.getAttribute('aria-busy')).toBe('true');
      expect(await copy.isDisabled()).toBe(true);
      expect(await dialog.innerText()).not.toContain('正在准备文件');
      await page.evaluate(() => (window as any).__nodeToastTest.finishCopy());
      await page.locator('.m-toast-err').filter({ hasText: '复制到剪贴板失败' }).waitFor();
      expect(await dialog.getAttribute('aria-owns')).toBe('mobile-toast-host');
      expect(await page.locator('.mn-notice.err').count()).toBe(0);
      expect(await page.locator('.m-toast-ok').count()).toBe(0);

      await page.evaluate(() => { Object.assign((window as any).__nodeToastTest, { failCopy: false, pauseCopy: false }); });
      await page.getByRole('dialog').getByRole('button', { name: '复制链接' }).click();
      await page.locator('.m-toast-ok').filter({ hasText: '已复制分享链接' }).waitFor();
      expect(await page.locator('.m-toast-ok').filter({ hasText: '已复制分享链接' }).count()).toBe(1);
      expect(await page.locator('.mn-notice').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__nodeToastTest.writes)).toEqual(['vless://example']);
    } finally { await page.close(); }
  }, 30_000);

  it('reports unsupported share links once without changing the menu or attempting clipboard write', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__nodes-toast?mode=unsupported-copy`);
      await page.getByRole('button', { name: /测试节点.*更多/ }).click();
      const copy = page.getByRole('dialog').getByRole('button', { name: '复制链接', exact: true });
      await copy.click();
      const notice = page.locator('.m-toast-err').filter({ hasText: '该协议没有标准分享链接，无法复制' });
      await notice.waitFor();
      expect(await notice.count()).toBe(1);
      expect(await copy.isEnabled()).toBe(true);
      expect(await page.locator('.mn-notice').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__nodeToastTest.writes)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);

  it.each([
    ['warp-staged', 1],
    ['warp-staged-retry', 2],
  ])('staging a persisted WARP deletion (%s) leaves the pending entry without reopening registration or reporting completion', async (mode, saves) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__nodes-toast?mode=${mode}`);
      await page.getByRole('button', { name: '重新注册 WARP' }).click();
      if (mode === 'warp-staged-retry') {
        const retry = page.locator('.m-toast-err').getByRole('button', { name: '重试', exact: true });
        await retry.click({ timeout: 4_000 });
        await page.waitForFunction(() => typeof (window as any).__nodeToastTest.finishRetry === 'function',
          undefined, { timeout: 4_000 });
        await retry.waitFor({ state: 'detached', timeout: 2_000 });
        await page.evaluate(() => (window as any).__nodeToastTest.finishRetry());
      }
      await page.waitForFunction(() => (window as any).__nodeToastTest.entries?.().length === 1);
      const result = await page.evaluate(() => {
        const test = (window as any).__nodeToastTest;
        return { opened: test.opened, deleted: test.deleted, entries: test.entries(), hotOnlyDeletes: test.hotOnlyDeletes };
      });
      expect(result.opened).toBe(0);
      expect(result.deleted).toBe(0);
      expect(result.hotOnlyDeletes).toBe(saves);
      expect(result.entries).toMatchObject([{ id: 'server:warp-1', nextValue: null }]);
      expect(await page.locator('.m-toast-ok').count()).toBe(0);
    } finally { await page.close(); }
  }, 30_000);

  it('direct WARP deletion completes before opening registration and showing one Toast', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__nodes-toast?mode=warp-direct`);
      await page.getByRole('button', { name: '重新注册 WARP' }).click();
      await page.locator('.m-toast-ok').filter({ hasText: '已注销' }).waitFor();
      const result = await page.evaluate(() => {
        const test = (window as any).__nodeToastTest;
        return { opened: test.opened, deleted: test.deleted, entries: test.entries() };
      });
      expect(result).toEqual({ opened: 1, deleted: 1, entries: [] });
      expect(await page.locator('.m-toast-ok').filter({ hasText: '已注销' }).count()).toBe(1);
    } finally { await page.close(); }
  }, 30_000);

  it.each([
    ['ts-applied', '已切换', false],
    ['ts-restarting', '正在重启', true],
  ])('Tailscale node receipt %s drives the nodes screen feedback', async (mode, expected, notice) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__nodes-toast?mode=${mode}`);
      await page.locator('.mn-seg').filter({ hasText: '组网' }).click();
      const row = page.locator('[data-exit-write="node-use"]');
      await row.click();
      expect(await page.evaluate(() => (window as any).__nodeToastTest.switched)).toEqual([]);
      expect(await row.evaluate(button => button.classList.contains('confirming'))).toBe(true);
      await row.click();
      expect(await page.evaluate(() => (window as any).__nodeToastTest.switched)).toEqual(['ts-1']);
      if (notice) {
        await page.locator('.mn-notice').filter({ hasText: expected }).waitFor();
        expect(await page.locator('.mn-notice').filter({ hasText: '正在应用连接更改' }).count()).toBe(0);
        expect(await page.locator('.m-toast-ok').count()).toBe(0);
      } else {
        await page.locator('.m-toast-ok').filter({ hasText: expected }).waitFor();
        expect(await page.locator('.mn-notice').count()).toBe(0);
      }
    } finally { await page.close(); }
  }, 30_000);

  it.each([
    ['ts-account-empty', '登录'],
    ['ts-account-existing', '切换账号'],
    ['ts-account-unknown', '登录 / 切换账号'],
  ])('unselected Tailscale node %s opens its own login form from the action sheet', async (mode, label) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__nodes-toast?mode=${mode}`);
      await page.locator('.mn-seg').filter({ hasText: '组网' }).click();
      await page.getByRole('button', { name: /Tailscale.*更多/ }).click();
      await page.getByRole('dialog').getByRole('button', { name: label, exact: true }).click();
      expect(await page.evaluate(() => (window as any).__nodeToastTest.forms())).toEqual([
        { kind: 'ts-login', serverId: 'ts-1' },
      ]);
      expect(await page.evaluate(() => (window as any).__nodeToastTest.selected())).toBe(DIRECT_SERVER_ID);
      expect(await page.evaluate(() => (window as any).__nodeToastTest.switched)).toEqual([]);
    } finally { await page.close(); }
  }, 30_000);
});
