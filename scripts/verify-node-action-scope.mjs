// End-to-end UI assertions: the real App emits mock IPC, never network probes.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { serve } from './capture-screenshots.mjs';

const require = createRequire(new URL('../ui/package.json', import.meta.url));
const { chromium } = require('@playwright/test');
const zh = require('./src/i18n/locales/zh-CN.json');
const server = await serve(undefined, 0);
const browser = await chromium.launch({ executablePath: process.env.POLARIS_TEST_CHROMIUM_PATH });
try {
  for (const mobile of [false, true]) {
    const page = await browser.newPage({
      viewport: mobile ? { width: 390, height: 760 } : { width: 1220, height: 760 },
      hasTouch: mobile,
      isMobile: mobile,
    });
    page.setDefaultTimeout(6500);
    await page.addInitScript(mobile => {
      localStorage.setItem('polaris.language', 'zh-CN');
      const node = (id, name, subscriptionId) => ({ id, name, protocol: 'trojan', address: id + '.example.com', port: 443, password: 'fixture', subscriptionId });
      const servers = [node('alpha', 'Alpha'), node('bravo', 'Bravo'), node('charlie', 'Charlie', 'fixture-sub')];
      window.speedCalls = [];
      window.isTauri = true;
      window.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: mobile ? 'android' : 'linux' };
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => Promise.resolve() };
      const results = {
        config_get: {
          servers, selectedServerId: 'bravo', subscriptions: [{ id: 'fixture-sub', name: 'Fixture Subscription', url: 'https://subscriptions.example.com/list' }],
          language: 'zh-CN', uiTheme: 'light', proxyMode: 'smart', proxyModeType: 'tun',
        },
        proxy_get_status: { running: true, actualServerId: 'bravo', mainGeneration: 1, startTime: 1000 },
        config_get_privacy_mode: false,
        server_identity_conflicts: { version: 'fixture', groups: [] },
      };
      window.__TAURI_INTERNALS__ = {
        invoke: async (command, args) => {
          if (command === 'server_speed_test') {
            window.speedCalls.push(args.serverIds);
            return { success: true, data: { results: [] } };
          }
          return { success: true, data: results[command] };
        },
        transformCallback: callback => { const id = Math.random(); window[id] = callback; return id; },
      };
    }, mobile);
    await page.goto(`http://127.0.0.1:${server.address().port}/${mobile ? 'mobile' : 'index'}.html`);
    const nav = mobile ? '.m-nav' : '.side';
    await page.locator(nav).getByRole('button', { name: mobile ? zh.mobileNav.nodes : zh.sidebar.server, exact: true }).click();
    await page.getByText(zh.nodes.tab.manual, { exact: true }).first().click();
    if (mobile) {
      const heading = page.getByRole('heading', { name: zh.mobileNav.nodes });
      assert.equal(await heading.count(), 1);
      assert.ok((await heading.boundingBox())?.height <= 1);
      const cards = page.locator('.mn-list[data-node-card-columns="1"] > .mn-row');
      assert.equal(await cards.count(), 2);
      const first = await cards.nth(0).boundingBox(), second = await cards.nth(1).boundingBox();
      assert.ok(first && second && Math.abs(first.x - second.x) < 1 && second.y > first.y + first.height);
    }
    await page.locator('.floating-actions-trigger').click();
    const panel = page.locator('.floating-actions-panel[data-expanded=true]');
    const group = panel.getByRole('button', { name: zh.nodes.speedScope.groupAction });
    if (mobile) await panel.getByRole('button', { name: zh.common.search }).click();
    await panel.getByRole('searchbox').fill('Alpha');
    if (mobile) {
      await panel.getByRole('button', { name: zh.common.closeSearch, exact: true }).waitFor();
      assert.equal(await panel.locator('.m-toolbar-search-clear').count(), 0);
    }
    await group.click();
    await page.waitForFunction(() => window.speedCalls.length === 1);
    assert.deepEqual((await page.evaluate(() => window.speedCalls[0])).sort(), ['alpha', 'bravo']);
    await panel.getByRole('button', { name: zh.nodes.testAll, exact: true }).click();
    await page.waitForFunction(() => window.speedCalls.length === 2);
    assert.deepEqual((await page.evaluate(() => window.speedCalls[1])).sort(), ['alpha', 'bravo', 'charlie']);
    await panel.getByRole('button', { name: zh.nodes.batch, exact: true }).click();
    const alpha = mobile ? page.locator('.mn-row-main').filter({ hasText: 'Alpha' }) : page.locator('[data-node-id="alpha"]');
    await alpha.click();
    const launcher = page.locator('.floating-actions-trigger');
    if (await launcher.getAttribute('aria-expanded') === 'false') await launcher.click();
    await panel.getByRole('button', { name: zh.nodes.speedScope.selectionAction, exact: true }).click();
    await page.waitForFunction(() => window.speedCalls.length === 3);
    assert.deepEqual(await page.evaluate(() => window.speedCalls[2]), ['alpha']);
    if (mobile) await panel.getByRole('button', { name: zh.common.search, exact: true }).click();
    await panel.getByRole('searchbox').fill('will-not-match');
    await launcher.click();
    await panel.waitFor({ state: 'hidden' });
    const bravo = mobile ? page.locator('.mn-row-main').filter({ hasText: 'Bravo' }) : page.locator('[data-node-id="bravo"]');
    await bravo.waitFor();

    console.log(mobile ? '390px mobile' : '1220px desktop', 'group unaffected by search, all includes subscriptions, selection respects checked nodes');
    await page.close();
  }
} finally {
  await browser.close();
  server.close();
}
