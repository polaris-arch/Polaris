// Exercises the built WebView bridge without claiming UIKit placement or transport.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { serve } from './capture-screenshots.mjs';

const { chromium } = createRequire(new URL('../ui/package.json', import.meta.url))('@playwright/test');
const server = await serve(undefined, 0);
const browser = await chromium.launch({ executablePath: process.env.POLARIS_TEST_CHROMIUM_PATH });
try {
  const page = await browser.newPage({ viewport: { width: 844, height: 430 }, isMobile: true, hasTouch: true });
  page.setDefaultTimeout(6500);
  await page.addInitScript(() => {
    window.isTauri = true;
    window.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: 'ios' };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => Promise.resolve() };
    window.__polarisIosViewport = { sequence: 1, documentId: 'routing-fixture', value: {
      width: 844, height: 430, top: 0, right: 0, left: 0, bottom: 0, isPad: false,
      horizontalSizeClass: 'regular', verticalSizeClass: 'compact', verticalBarSide: 'left',
      verticalBarLayout: { frame: { x: 0, y: 0, width: 64, height: 430 } }, reservedRegions: [],
    } };
    window.routingFixtureSnapshots = [];
    window.__TAURI_INTERNALS__ = {
      invoke: (cmd, args) => {
        if (cmd === 'config_get') return Promise.resolve({ success: true, data: {
          servers: [], language: 'zh-CN', uiTheme: 'light', proxyMode: 'smart', proxyModeType: 'tun',
        } });
        if (cmd === 'mobile_set_tab_navigation') {
          window.routingFixtureSnapshots.push(args);
          return Promise.resolve({ success: true, data: { managed: true } });
        }
        return Promise.resolve({ success: true, data: cmd === 'proxy_get_status' ? { running: false } : cmd === 'config_get_privacy_mode' ? false : undefined });
      },
      transformCallback: callback => { const id = Math.random(); window[id] = callback; return id; },
    };
  });
  await page.goto(`http://127.0.0.1:${server.address().port}/mobile.html`);
  const find = kind => page.waitForFunction(kind => {
    const snap = window.routingFixtureSnapshots.at(-1);
    return snap?.pageAction?.items[0]?.kind === kind ? snap.pageAction.id : false;
  }, kind, { timeout: 5000 }).then(v => v.jsonValue());
  await find('routing');
  const inline = page.locator('[data-home-card="mode-chips"] .h-route-option').first();
  assert.ok(await inline.isVisible(), 'fallback options remain visible before UIKit acknowledgement');
  const accepted = async kind => page.waitForFunction(kind => {
    const last = window.routingFixtureSnapshots.at(-1)?.pageAction;
    return last?.items[0]?.kind === kind && window.__polarisIosPageAction?.present(last.id) ? last.id : false;
  }, kind, { timeout: 5000 }).then(value => value.jsonValue());
  const id = await accepted('routing');
  await inline.waitFor({ state: 'hidden' });
  await page.evaluate(id => window.__polarisIosPageAction.perform(id, 'routing'), id);
  await page.getByRole('dialog', { name: '分流策略' }).getByRole('button', { name: '智能' }).waitFor();
  const close = await accepted('close');
  await page.evaluate(id => window.__polarisIosPageAction.perform(id, 'close'), close);
  await page.getByRole('dialog', { name: '分流策略' }).waitFor({ state: 'hidden' });
  const next = await find('routing');
  assert.notEqual(next, id);
  assert.equal(await page.evaluate(id => window.__polarisIosPageAction.present(id), id), false);
  console.log('Routing fallback, native acknowledgement, sheet opening and closing, stale command rejection: passed');

  const navigate = async destination => {
    await page.waitForFunction(() => window.routingFixtureSnapshots.at(-1)?.visible === true);
    await page.evaluate(id => window.dispatchEvent(
      new CustomEvent('polaris:ios-tab-navigation-intent', { detail: { id } }),
    ), destination);
  };
  await navigate('nodes');
  const nodeAction = await find('commands');
  assert.ok(await page.locator('.mn-toolbar-actions').isVisible(), 'nodes preserve inline controls before ACK');
  await accepted('commands');
  await page.evaluate(id => window.__polarisIosPageAction.perform(id, 'commands'), nodeAction);
  const panel = page.locator('.m-native-commands-panel[data-expanded=true]');
  await panel.waitFor();
  assert.equal(await page.locator('.floating-actions-trigger:visible').count(), 0);
  await panel.getByRole('button', { name: '添加', exact: true }).waitFor();
  const scroll = await page.locator('.m-scroll').evaluate(node => node.scrollTop);
  await page.evaluate(id => window.__polarisIosPageAction.perform(id, 'commands'), nodeAction);
  await panel.waitFor({ state: 'hidden' });
  assert.equal(await page.locator('.m-scroll').evaluate(node => node.scrollTop), scroll);
  await navigate('rules');
  await page.locator('.mr-screen').waitFor();
  assert.equal(await page.evaluate(id => window.__polarisIosPageAction.present(id), nodeAction), false);
  await page.getByRole('tab', { name: /^DNS/ }).click();
  const dns = await find('commands');
  assert.notEqual(dns, nodeAction);
  await accepted('commands');
  await page.evaluate(id => window.__polarisIosPageAction.perform(id, 'commands'), dns);
  await panel.waitFor();
  assert.equal(await panel.locator('button').count(), 2);
  for (const [name, pageId, buttonCount] of [
    [/^应用/, 'apps', 2],
    [/^资源/, 'resources', 4],
  ]) {
    await page.getByRole('tab', { name }).click();
    await page.locator(`.m-native-commands-bridge[data-ios-page-id="${pageId}"]`).waitFor({ state: 'attached' });
    await page.waitForFunction(id => window.routingFixtureSnapshots.at(-1)?.pageAction?.id !== id, dns);
    const actionId = await accepted('commands');
    await page.evaluate(id => window.__polarisIosPageAction.perform(id, 'commands'), actionId);
    await panel.waitFor();
    assert.equal(await panel.locator('button').count(), buttonCount);
    const box = await panel.boundingBox();
    assert.ok(box && box.x >= 0 && box.y >= 0 && box.x + box.width <= 844.5 && box.y + box.height <= 430.5);
  }
  await page.evaluate(() => window.dispatchEvent(new Event('polaris:ios-tab-navigation-unavailable')));
  await panel.waitFor({ state: 'hidden' });
  await page.locator('.m-nav').waitFor();
  console.log('Node, DNS, apps and resources native routing, inline fallback and close without scroll: passed');

} finally {
  await browser.close();
  server.close();
}
