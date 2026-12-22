import path from 'node:path';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { MobileField } from '/src/mobile/forms/FormFields';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { openMobileForm } from '/src/mobile/forms/form-store';
import { mockIPC } from '@tauri-apps/api/mocks';
import { SettingsRow, MobileSwitch } from '/src/mobile/settings/SettingsChrome';
import { MobileInfo } from '/src/mobile/MobileInfo';
import { GeoCard } from '/src/components/screens/rules/GeoCard';
import { TrafficSegment } from '/src/mobile/screens/rules/TrafficSegment';
import { DnsSegment } from '/src/mobile/screens/rules/DnsSegment';
import { DnsDefaultsRows } from '/src/mobile/settings/DnsPage';
import { DEMO_CONFIG } from '/harness-fixture';
import { initTooltips } from '/src/lib/tooltip-engine';
import zhCN from '/src/i18n/locales/zh-CN.json';
import i18n, { i18nReady } from '/src/i18n';
import '/src/styles/index.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/screens/rules/rules-screen.css';
await i18nReady; i18n.addResourceBundle('zh-CN', 'translation', zhCN, true, true); await i18n.changeLanguage('zh-CN');
const t = (key) => i18n.t(key);
const test = window.__helpTest = { changes: 0 };
const field = { t: 'text', k: 'pin', label: 'node.field.certSha256', hint: 'node.field.certPinHint' };
function RegionFixture({ desktop }) {
  const [regionRouting, setRegionRouting] = React.useState({ enabled: true, region: 'cn', reverse: false });
  const change = next => { test.changes++; setRegionRouting(next); };
  return desktop
    ? <GeoCard regionRouting={regionRouting} onChange={change} />
    : <main className="mobile-root"><TrafficSegment t={t} modeInactive
        regionRouting={regionRouting} onRegionChange={change} onBackToSmart={() => {}} rows={[]}
        errorOf={key => key === 'regionRouting' ? '地区分流保存失败' : undefined} /></main>;
}
const regionFixture = new URLSearchParams(location.search).get('region');
if (regionFixture === 'desktop') initTooltips();
const nodePlatform = new URLSearchParams(location.search).get('node');
if (nodePlatform) {
  document.documentElement.dataset.mobileOs = nodePlatform;
  mockIPC((command) => ({ success: true, data: command === 'config_get' ? { servers: [], subscriptions: [] } : [] }));
  openMobileForm({ kind: 'node' });
}
createRoot(document.getElementById('root')).render(nodePlatform
  ? <main className="mobile-root"><MobileFormHost /></main>
  : regionFixture === 'dns'
  ? <main className="mobile-root"><DnsSegment t={t} rows={[]} defaultControls={<DnsDefaultsRows config={DEMO_CONFIG} ruleCard write={() => test.changes++} />}
      errorOf={() => undefined} systemPaneAbsentReason="fixture-system" /></main>
  : regionFixture
  ? <RegionFixture desktop={regionFixture === 'desktop'} />
  : <main className="mobile-root">
  <MobileField spec={field} value="fixture-pin" t={t} onChange={() => test.changes++} />
  <MobileField spec={{t:'switch',k:'mesh',label:'wg.alwaysRoute',hint:'wg.alwaysRouteHint',disabled:true,disabledHint:'meshInbound.pendingApply'}} value={false} t={t} onChange={() => test.changes++} />
  <SettingsRow id="logs" label="日志" descDetails={t('settings.advanced.disableLogFileDescFull')} problem="当前校验错误" hint="当前不可操作原因" control={<MobileSwitch checked={false} ariaLabel="日志开关" onChange={() => test.changes++} />} />
  <SettingsRow id="backup" label="系统备份" descDetails={t('mobileSettings.backup.systemBackupDesc')} />
  <div className="m-form-hint" data-auth-switch><MobileInfo title="Auth Key" summary={t('mobileHelp.tsAuthKeySwitch')} details={t('ts.authKeySwitchLogoutNote')} /></div>
  <div data-dynamic><MobileInfo title="动态规则" summary="匹配范围" details={<p>网段：10.0.0.0/8；名单：fixture-a；数量：3</p>} /></div>
</main>);
`;
let browser: Browser;
let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile authored help consumers', () => {
  setupViteBrowser('polaris-help-consumer-vite-', root, {
    name: 'help-consumer-fixture',
    resolveId(id) { if (id === '/help-consumer-fixture.tsx') return id; },
    load(id) { if (id === '/help-consumer-fixture.tsx') return entry; },
    configureServer(vite) { vite.middlewares.use('/__help', async (_req, res) => {
      const html = await vite.transformIndexHtml('/__help', '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/help-consumer-fixture.tsx"></script></html>');
      res.setHeader('Content-Type', 'text/html'); res.end(html);
    }); },
  }, (readyBrowser, readyOrigin) => {
    browser = readyBrowser;
    origin = readyOrigin;
  });

  it('physical i clicks preserve fields/switches and show complete certificate/security text', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(8_000);
    await page.goto(origin + '/__help');
    const field = page.locator('.m-form-row').first();
    await field.getByRole('button').click();
    const dialog = page.locator('.m-info-layer');
    await dialog.waitFor();
    expect(await dialog.innerText()).toContain('取代 CA 与域名校验');
    expect(await dialog.innerText()).toContain('只比对服务器证书本身');
    expect(await dialog.innerText()).toContain('Base64');
    await page.keyboard.press('Escape');
    await page.locator('.m-info-layer').waitFor({ state: 'detached' });
    expect(await page.locator('.m-info-layer').count()).toBe(0);
    expect(await field.locator('input').inputValue()).toBe('fixture-pin');
    expect(await page.evaluate(() => (window as any).__helpTest.changes)).toBe(0);
    expect(await field.getByRole('button').evaluate(node => node === document.activeElement)).toBe(true);
    expect(await page.locator('label button, p .m-info-trigger, button button').count()).toBe(0);
    const disabled = page.locator('.m-form-switch');
    expect(await disabled.locator('.m-info-trigger').count()).toBe(0);
    expect(await disabled.innerText()).not.toContain('运行中的隧道');
    const switchHelp = disabled.getByRole('switch');
    expect(await switchHelp.getAttribute('data-disabled-reason')).toBe('');
    await switchHelp.focus();
    await switchHelp.press('Space');
    await dialog.waitFor();
    expect(await dialog.innerText()).toContain('运行中的隧道');
    expect(await switchHelp.getAttribute('aria-checked')).toBe('false');
    expect(await page.evaluate(() => (window as any).__helpTest.changes)).toBe(0);
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'detached' });
    expect(await switchHelp.evaluate(node => node === document.activeElement)).toBe(true);
    await page.close();
  }, 30_000);

  it('visible consequences/errors remain outside details and i never toggles settings', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(8_000);
    await page.goto(origin + '/__help');
    const logs = page.locator('[data-setting="logs"]');
    await logs.locator('.m-info-trigger').click();
    expect(await page.locator('.m-info-layer').innerText()).toContain('崩溃检测仍可用');
    expect(await page.evaluate(() => (window as any).__helpTest.changes)).toBe(0);
    await page.keyboard.press('Escape');
    await page.locator('.m-info-layer').waitFor({ state: 'detached' });
    expect(await logs.innerText()).not.toContain('实时日志与日志诊断不可用');
    expect(await logs.innerText()).toContain('当前校验错误');
    expect(await logs.innerText()).toContain('当前不可操作原因');
    expect(await logs.getByRole('switch').getAttribute('aria-checked')).toBe('false');
    const backup = page.locator('[data-setting="backup"]');
    expect(await backup.innerText()).not.toContain('节点凭据和订阅');
    await backup.locator('.m-info-trigger').click();
    expect(await page.locator('.m-info-layer').innerText()).toContain('节点凭据和订阅');
    expect(await page.locator('.m-info-layer').innerText()).toContain('上面的导出不受此开关影响');
    await page.keyboard.press('Escape');
    await page.locator('.m-info-layer').waitFor({ state: 'detached' });
    expect(await page.locator('[data-auth-switch]').innerText()).toContain('退出当前登录');
    await page.locator('[data-dynamic] .m-info-trigger').click();
    expect(await page.locator('.m-info-layer').innerText()).toContain('网段：10.0.0.0/8；名单：fixture-a；数量：3');
    await page.close();
  }, 30_000);

  it.each(['desktop', 'mobile'] as const)('%s region help is readable by touch and keyboard without changing switches', async (platform) => {
    const desktop = platform === 'desktop';
    const page = await browser.newPage({ hasTouch: true, viewport: { width: desktop ? 900 : 390, height: 844 } });
    page.setDefaultTimeout(8_000);
    try {
      await page.goto(origin + '/__help?region=' + platform);
      const card = page.locator(desktop ? '.geo-card' : '.mr-geo-card');
      const regionHelp = card.getByRole('button', { name: '查看地区分流说明' });
      const reverseHelp = card.getByRole('button', { name: '查看回国说明' });
      const regionSwitch = card.getByRole('switch', { name: '地区分流' });
      const reverseSwitch = card.getByRole('switch', { name: '回国' });
      const help = page.locator(desktop ? '#tip.show' : '.m-info-layer');
      const forwardText = '你所在地区的流量直连，其余全部走代理';
      const reverseText = '你所在地区的流量走代理，其余全部直连';
      const backHomeText = '本地走代理、海外直连——海外访问所选地区的本地内容。';
      const changes = () => page.evaluate(() => (window as any).__helpTest.changes);
      await regionHelp.waitFor();
      for (const trigger of [regionHelp, reverseHelp]) {
        const box = await trigger.boundingBox();
        expect(box?.width).toBeGreaterThanOrEqual(44);
        expect(box?.height).toBeGreaterThanOrEqual(44);
      }
      expect(await card.innerText()).not.toContain(forwardText);
      expect(await card.innerText()).not.toContain(backHomeText);
      expect(await card.innerText()).not.toContain('智能模式');
      if (!desktop) {
        expect(await card.getByRole('alert').innerText()).toBe('地区分流保存失败');
        expect(await page.getByRole('button', { name: '切回智能' }).isVisible()).toBe(true);
        const modeHelp = page.getByRole('button', { name: '查看流量分流仅在智能模式下生效说明' });
        await modeHelp.tap();
        expect(await help.innerText()).toContain('DNS 解析规则仍会生效');
        await page.keyboard.press('Escape');
        await help.waitFor({ state: 'detached' });
      }

      await regionHelp.tap();
      expect(await help.innerText()).toContain(forwardText);
      expect(await help.textContent()).not.toContain('拖拽或用行内按钮排序');
      if (desktop) {
        expect(await help.evaluate(node => getComputedStyle(node).whiteSpace)).toBe('pre-line');
      } else {
        expect(await help.locator('.m-info-body > p').allTextContents()).toEqual([
          forwardText, '分流优先级 · 从左到右，先命中先生效',
        ]);
      }
      expect(await regionSwitch.getAttribute('aria-checked')).toBe('true');
      expect(await reverseSwitch.getAttribute('aria-checked')).toBe('false');
      expect(await changes()).toBe(0);
      await page.keyboard.press('Escape');
      await help.waitFor({ state: 'detached' });
      if (!desktop) expect(await regionHelp.evaluate(node => node === document.activeElement)).toBe(true);

      await reverseHelp.focus();
      await page.keyboard.press('Enter');
      expect(await help.innerText()).toContain(backHomeText);
      expect(await changes()).toBe(0);
      await page.keyboard.press('Escape');
      await help.waitFor({ state: 'detached' });
      await reverseSwitch.tap();
      expect(await reverseSwitch.getAttribute('aria-checked')).toBe('true');
      expect(await changes()).toBe(1);
      expect(await card.innerText()).not.toContain(reverseText);
      await regionHelp.tap();
      expect(await help.innerText()).toContain(reverseText);
      expect(await changes()).toBe(1);
      await page.keyboard.press('Escape');
      const region = card.getByRole('button', { name: '伊朗' });
      await region.tap();
      expect(await region.getAttribute(desktop ? 'class' : 'aria-pressed')).toBe(desktop ? 'on' : 'true');
      await regionSwitch.tap();
      expect(await regionSwitch.getAttribute('aria-checked')).toBe('false');
      expect(await region.count()).toBe(0);
      expect(await changes()).toBe(3);
    } finally {
      await page.close();
    }
  }, 30_000);

  it('DNS explains built-in rule precedence from the system and default help buttons', async () => {
    const page = await browser.newPage({ hasTouch: true, viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__help?region=dns');
      expect(await page.locator('.mr-fold').count()).toBe(0);
      for (const [title, precedence] of [
        ['系统保护规则', '始终优先于自定义规则'],
        ['默认规则', '系统规则和自定义规则均未命中时，使用这里选择的处理方式。'],
      ]) {
        const trigger = page.getByRole('button', { name: `查看${title}说明`, exact: true });
        await trigger.tap({ timeout: 2_500 });
        const dialog = page.getByRole('dialog', { name: title, exact: true });
        expect(await dialog.getByText('内置', { exact: true }).count()).toBe(0);
        expect(await dialog.getByText(precedence, { exact: true }).isVisible()).toBe(true);
        const rows = title === '系统保护规则' ? 3 : 0;
        expect(await dialog.locator('dl dt').count()).toBe(rows);
        expect(await dialog.locator('dl dd').count()).toBe(rows);
        await page.keyboard.press('Escape');
        await dialog.waitFor({ state: 'detached' });
        expect(await trigger.evaluate(node => node === document.activeElement)).toBe(true);
        expect(await page.evaluate(() => (window as any).__helpTest.changes)).toBe(0);
      }
    } finally {
      await page.close();
    }
  }, 30_000);

  it.each(['android', 'ios'])('%s uses node form help after switching protocols through the host', async (platform) => {
    const page = await browser.newPage({ hasTouch: true, viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(8_000);
    try {
      await page.goto(origin + '/__help?node=' + platform);
      const protocol = page.locator('#mnf-proto');
      expect(await protocol.innerText()).toContain('VLESS');
      await page.locator('#mnf-name').fill('fixture-draft');
      await protocol.tap();
      await page.getByRole('option', { name: 'Hysteria2' }).tap();
      expect(await protocol.innerText()).toContain('Hysteria2');
      expect(await page.locator('#mnf-name').inputValue()).toBe('fixture-draft');
      for (const groupName of ['传输', '高级']) {
        const group = page.getByRole('button', { name: groupName, exact: true });
        if (await group.count() && await group.getAttribute('aria-expanded') === 'false') await group.tap();
      }
      const fieldHelp = page.getByRole('button', { name: '查看传输方式说明' });
      const warning = page.getByText('跳过 TLS 证书校验（不推荐）');
      expect(await warning.isVisible()).toBe(true);
      expect(await page.getByText('限制该节点承载的网络类型', { exact: false }).count()).toBe(0);
      await fieldHelp.tap();
      const help = page.locator('.m-info-layer');
      expect(await help.innerText()).toContain('限制该节点承载的网络类型');
      await page.keyboard.press('Escape');
      await help.waitFor({ state: 'detached' });
      expect(await fieldHelp.evaluate(node => node === document.activeElement)).toBe(true);
      expect(await page.getByRole('switch', { name: '允许不安全证书' }).getAttribute('aria-checked')).toBe('false');
    } finally {
      await page.close();
    }
  }, 30_000);
});
