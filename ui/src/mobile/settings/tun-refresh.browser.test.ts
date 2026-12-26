import path from 'node:path';
import { tmpdir } from 'node:os';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { TunPage } from '/src/mobile/settings/TunPage';
import { useAppStore } from '/src/store/app-store';
import { api } from '/src/ipc/api-client';
import fixture from '/src/contracts/mesh-route-report.fixture.json';
import zhCN from '/src/i18n/locales/zh-CN.json';
import i18n, { i18nReady } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/settings/settings.css';
import '/src/mobile/redesign.css';
await i18nReady; i18n.addResourceBundle('zh-CN','translation',zhCN,true,true); await i18n.changeLanguage('zh-CN');
const pending=[];
const control=window.__forceRouteTest={count:0,resolve:report=>pending.shift()?.resolve(report??fixture),reject:()=>pending.shift()?.reject(Error('read failed')),unmount:()=>{},changeConfig:()=>{}};
control.status=(mainGeneration, meshRouteSourceRevision, uptime=0)=>useAppStore.setState({
  proxyStatus:{running:true,mainGeneration,meshRouteSourceRevision,uptime,startTime:1}
});
api.config.meshRouteReport=()=>new Promise((resolve,reject)=>{control.count++;pending.push({resolve,reject});});
const initialConfig={tunConfig:{stack:'auto',autoRoute:true,strictRoute:true,inboundExcludeCidrs:[]},dnsConfig:{enableFakeIp:true},enableIPv6:false,
  servers:[],bypassLAN:false,bypassLANList:[],configSchemaVersion:1};
function App(){const [mounted,setMounted]=useState(true);const [config,setConfig]=useState(initialConfig);
 control.unmount=()=>setMounted(false);control.changeConfig=()=>setConfig(previous=>({...previous,enableIPv6:!previous.enableIPv6}));
 return <main className="m-shell"><div className="ms-flow">{mounted&&<TunPage config={config} update={()=>Promise.resolve()} commit={()=>{}}/>}</div></main>;
}
createRoot(document.getElementById('root')).render(<App/>);
`;

let browser: Browser; let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile TUN report refresh', () => {
  setupViteBrowser('polaris-tun-refresh-vite-', root, {
    name: 'tun-refresh-fixture',
    resolveId(id) { if (id === '/tun-refresh-fixture.tsx') return id; },
    load(id) { if (id === '/tun-refresh-fixture.tsx') return entry; },
    configureServer(vite) { vite.middlewares.use('/__tun-refresh', async (_req, res) => {
      const html = await vite.transformIndexHtml('/__tun-refresh',
        '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/tun-refresh-fixture.tsx"></script></html>');
      res.setHeader('Content-Type', 'text/html'); res.end(html);
    }); },
  }, (readyBrowser, readyOrigin) => {
    browser = readyBrowser;
    origin = readyOrigin;
  });

  it('refreshes on runtime replacement and mesh source revision but ignores uptime ticks', async () => {
    const page = await browser.newPage({ viewport: { width: 320, height: 740 } });
    try {
      await page.goto(origin + '/__tun-refresh');
      const waitForReads = (count: number) => page.waitForFunction(
        expected => (window as any).__forceRouteTest?.count === expected, count, { timeout: 5000 },
      );
      await waitForReads(1);
      await page.evaluate(() => (window as any).__forceRouteTest.status(1, 2));
      await waitForReads(2);
      await page.evaluate(() => (window as any).__forceRouteTest.status(1, 4));
      await waitForReads(3);
      await page.evaluate(() => (window as any).__forceRouteTest.status(2, 4));
      await waitForReads(4);
      await page.evaluate(() => (window as any).__forceRouteTest.status(2, 4, 10));
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      expect(await page.evaluate(() => (window as any).__forceRouteTest.count)).toBe(4);
    } finally {
      await page.close();
    }
  });

  it('loads once, prevents duplicate refreshes, retains the last report on failure, and recovers', async () => {
    const page = await browser.newPage({ viewport: { width: 320, height: 740 } });
    await page.goto(origin + '/__tun-refresh');
    const refresh = page.getByRole('button', { name: '刷新 · 组网网段报告' });
    await refresh.waitFor();
    expect(await refresh.isDisabled()).toBe(true);
    expect(await page.getByRole('status').allInnerTexts()).toContain('正在刷新结算…');
    expect(await page.evaluate(() => (window as any).__forceRouteTest.count)).toBe(1);
    await page.evaluate(() => (window as any).__forceRouteTest.resolve());
    await page.waitForFunction(() => !document.querySelector('.ms-force-refresh')?.hasAttribute('disabled'));
    await page.getByText('网段 · 预览待应用').waitFor();
    await refresh.evaluate((button: HTMLButtonElement) => { button.click(); button.click(); });
    expect(await refresh.isDisabled()).toBe(true);
    expect(await page.evaluate(() => (window as any).__forceRouteTest.count)).toBe(2);
    expect(await page.getByText('网段 · 上次结果待刷新').isVisible()).toBe(true);
    await refresh.evaluate((button: HTMLButtonElement) => button.click());
    expect(await page.evaluate(() => (window as any).__forceRouteTest.count)).toBe(2);
    await page.evaluate(() => (window as any).__forceRouteTest.reject());
    await page.getByRole('alert').getByText('读取失败，暂时拿不到这份报告。').waitFor();
    expect(await refresh.isEnabled()).toBe(true);
    expect(await page.getByText('网段 · 上次结果待刷新').isVisible()).toBe(true);
    await refresh.click();
    await page.evaluate(() => (window as any).__forceRouteTest.resolve());
    await page.waitForFunction(() => !document.querySelector('.ms-force-refresh')?.hasAttribute('disabled'));
    expect(await page.getByRole('alert').count()).toBe(0);
    const paint = await refresh.evaluate(button => ({
      hit: button.getBoundingClientRect().height,
      inset: parseFloat(getComputedStyle(button, '::before').top),
    }));
    expect(paint).toEqual({ hit: 44, inset: 4 });
    await refresh.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(tmpdir(), 'polaris-tun-refresh-320.png') });
    await page.getByRole('button', { name: '查看组网网段报告说明' }).click();
    const dialog = page.getByRole('dialog', { name: '组网网段报告' });
    await dialog.waitFor();
    expect(await dialog.getByText('配置预览，尚待应用。').isVisible()).toBe(true);
    expect(await dialog.getByText('10.20.1.0/24').count()).toBeGreaterThan(0);
    await page.screenshot({ path: path.join(tmpdir(), 'polaris-tun-route-details-320.png') });
    await dialog.getByText('报告范围与说明').click();
    expect(await dialog.getByText('自定义流量规则可能改写这些网段的出口。').isVisible()).toBe(true);
    await page.evaluate(() => {
      document.documentElement.dataset.theme = 'dark';
      document.documentElement.style.fontSize = '32px';
    });
    const layout = await dialog.evaluate((element) => ({
      pageWidth: document.documentElement.scrollWidth,
      viewportWidth: window.innerWidth,
      panelWidth: element.querySelector('.m-form-panel')!.getBoundingClientRect().width,
      bodyScrollable: element.querySelector('.m-info-body')!.scrollHeight > element.querySelector('.m-info-body')!.clientHeight,
      closeVisible: element.querySelector('.m-sheet-close')!.getBoundingClientRect().bottom <= window.innerHeight,
    }));
    expect(layout.pageWidth).toBeLessThanOrEqual(layout.viewportWidth);
    expect(layout.panelWidth).toBeLessThanOrEqual(layout.viewportWidth);
    expect(layout.bodyScrollable).toBe(true);
    expect(layout.closeVisible).toBe(true);
    await page.screenshot({ path: path.join(tmpdir(), 'polaris-tun-route-details-dark-double-320.png') });
    await dialog.locator('.m-sheet-close').click();
    await refresh.click();
    await page.evaluate(() => (window as any).__forceRouteTest.unmount());
    await page.locator('.ms-force-refresh').waitFor({ state: 'detached' });
    await page.evaluate(() => (window as any).__forceRouteTest.resolve());
    expect(await page.locator('.ms-force-refresh').count()).toBe(0);
    await page.close();
  }, 30_000);

  it('supersedes an in-flight report when the effective configuration changes', async () => {
    const page = await browser.newPage({ viewport: { width: 320, height: 740 } });
    await page.goto(origin + '/__tun-refresh');
    await page.getByRole('button', { name: '刷新 · 组网网段报告' }).waitFor();
    expect(await page.evaluate(() => (window as any).__forceRouteTest.count)).toBe(1);
    await page.evaluate(() => (window as any).__forceRouteTest.changeConfig());
    await page.waitForFunction(() => (window as any).__forceRouteTest.count === 2);
    await page.evaluate(async () => {
      (window as any).__forceRouteTest.resolve();
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(await page.getByText('网段 · 预览待应用').count()).toBe(0);
    expect(await page.getByRole('button', { name: '刷新 · 组网网段报告' }).isDisabled()).toBe(true);
    await page.evaluate(() => (window as any).__forceRouteTest.resolve());
    await page.getByText('网段 · 预览待应用').waitFor();
    await page.close();
  }, 30_000);
});
