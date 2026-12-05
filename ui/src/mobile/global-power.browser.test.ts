import path from 'node:path';
import { chromium, type Browser } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const root = path.resolve(import.meta.dirname, '../..');
const fixture = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { MobileShell } from '/src/mobile/MobileShell';
import { MobileGlobalPower } from '/src/mobile/mobile-power';
import { GlobalPowerButton } from '/src/mobile/MobileGlobalPower';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { DEMO_CONFIG } from '/harness-fixture';
import i18n, { i18nReady } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
await i18nReady;
await i18n.changeLanguage('en-US');
document.documentElement.dataset.mobileOs = 'android';
const control = window.__powerFixture = {
  starts: 0, stops: 0,
  staged: () => useStagedConfigStore.setState({ entries: [{ id: 'staged-fixture' }] }),
  setRail: side => document.documentElement.dataset.mobileNavigationRail = side,
};
useAppStore.setState({
  config: DEMO_CONFIG, privacyMode: false, proxyStatus: { running: false },
  startProxy: async () => {
    control.starts++;
    useAppStore.setState({ proxyStarting: true });
    await new Promise(resolve => { control.finish = resolve; });
    useAppStore.setState({ proxyStarting: false, proxyStatus: { running: true, mainGeneration: 1 } });
  },
  stopProxy: async () => {
    control.stops++;
    useAppStore.setState({ proxyStatus: { running: false } });
  },
});
function App() {
  const [active, setActive] = useState('nodes');
  return <><MobileShell active={active} onSelect={setActive} powerAction={<GlobalPowerButton />}>
    <h1>{active}</h1><MobileGlobalPower slot="header" />
  </MobileShell><MobileFormHost /></>;
}
createRoot(document.getElementById('root')).render(<App />);
`;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('global power in Android viewport fixtures', () => {
  let server: ViteDevServer;
  let browser: Browser;
  let origin: string;
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0, hmr: false }, plugins: [{
      name: 'mobile-power-fixture',
      resolveId(id) { if (id === '/power-fixture.tsx') return id; },
      load(id) { if (id === '/power-fixture.tsx') return fixture; },
      configureServer(vite) { vite.middlewares.use('/__power', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__power',
          '<html lang="en"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/power-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen();
    const address = server.httpServer?.address();
    if (!address || typeof address !== 'object') throw new Error('Vite did not bind');
    origin = 'http://127.0.0.1:' + address.port;
    browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  it('keeps all five tab targets and continues a pending connection while switching pages', async () => {
    const page = await browser.newPage({ viewport: { width: 412, height: 780 } });
    page.setDefaultTimeout(5000);
    page.on('pageerror', error => console.error(error.message));
    try {
      await page.goto(origin + '/__power');
      const power = page.locator('.m-nav-power-row > .m-global-power');
      await power.waitFor();
      const boxes = await page.locator('.m-nav-item').evaluateAll(items => items.map(item => item.getBoundingClientRect().width));
      expect(boxes).toHaveLength(5);
      expect(Math.min(...boxes)).toBeGreaterThanOrEqual(64);
      const powerBox = (await power.boundingBox())!;
      expect(powerBox.x + powerBox.width).toBeLessThanOrEqual(412);
      await power.click();
      await page.getByRole('button', { name: 'Settings', exact: true }).click();
      await page.getByRole('heading', { name: 'settings', exact: true }).waitFor();
      expect(await power.isDisabled()).toBe(true);
      await page.evaluate(() => (window as any).__powerFixture.finish());
      await expect.poll(() => power.getAttribute('aria-label')).toBe('Disconnect');
      await power.click();
      await page.getByRole('dialog').getByRole('button', { name: 'Disconnect', exact: true }).click();
      await expect.poll(() => power.getAttribute('aria-label')).toBe('Connect');
      expect(await page.evaluate(() => [(window as any).__powerFixture.starts, (window as any).__powerFixture.stops])).toEqual([1, 1]);
    } finally { await page.close(); }
  }, 20_000);

  it('uses the header on a narrow screen and explains pending saves without starting', async () => {
    const page = await browser.newPage({ viewport: { width: 360, height: 800 } });
    page.setDefaultTimeout(5000);
    page.on('pageerror', error => console.error(error.message));
    try {
      await page.goto(origin + '/__power');
      const power = page.locator('.m-page .m-global-power');
      await power.waitFor();
      expect(await page.locator('.m-nav .m-nav-item').count()).toBe(5);
      await page.evaluate(() => (window as any).__powerFixture.staged());
      await power.click();
      const dialog = page.getByRole('dialog');
      await dialog.waitFor();
      expect(await dialog.innerText()).toContain('Save the configuration first');
      expect(await page.evaluate(() => (window as any).__powerFixture.starts)).toBe(0);
    } finally { await page.close(); }
  }, 20_000);
});
