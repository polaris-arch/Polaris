import { chromium, type Browser } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { UserConfig } from '../../contracts/types';
import zhCN from '../../i18n/locales/zh-CN.json';

// A real mobile form saves through each consumer; the screenshot is the actual TS settings
// form with an explicit allowlist. No native service, device, or account is contacted.
const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { mockIPC } from '@tauri-apps/api/mocks';
import { api } from '/src/ipc';
import { systemApi } from '/src/ipc/api-client';
import type { SaveOutcome, UserConfig } from '/src/contracts/types';
import { configBaseVersion } from '/src/lib/staged-config';
import { useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { useMobileFormStore } from '/src/mobile/forms/form-store';
import { NodeFormPanel } from '/src/mobile/forms/NodeFormPanel';
import { WgPanel } from '/src/mobile/forms/WgPanel';
import { TsSettingsPanel } from '/src/mobile/forms/TsSettingsPanel';
import { TsExitPanel } from '/src/mobile/forms/TsExitPanel';
import i18n, { i18nReady } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
import '/src/mobile/screens/rules/rules-redesign.css';
import '/src/mobile/connections/connections-redesign.css';
await i18nReady;
const query = new URLSearchParams(location.search);
const mode = query.get('mode') || 'ts';
const observed = query.has('observed');
const policy = query.has('lan') ? undefined : { mode: 'allowlist', rules: [
  { sourceCidrs: ['10.0.0.2/32'], network: 'tcp', ports: ['443'],
    ...(query.has('legacy-forward') ? { target: 'forward', targetCidrs: ['10.90.0.0/24'] } : { target: 'local' }) },
] };
const common = { name: mode + ' node', address: '203.0.113.7', port: 443, meshInboundPolicy: policy };
const clients = {
  'masque-client': { masqueClientSettings: {} },
  openconnect: { openconnectSettings: { username: 'fixture', password: 'synthetic', flavor: 'anyconnect' } },
  'openvpn-client': { openvpnClientSettings: { username: 'fixture', password: 'synthetic',
    tls: { certificate: ['-----BEGIN CERTIFICATE-----', 'SYNTHETIC', '-----END CERTIFICATE-----'] } } },
  'ikev2-client': { ikev2ClientSettings: { pre_shared_key: 'synthetic-key' }, meshRoutes: ['10.88.0.0/24'] },
};
const protocol = query.get('protocol') || 'masque-client';
const base = mode === 'node'
  ? { ...common, id: 'oc-1', protocol, ...clients[protocol] }
  : mode === 'wg'
  ? { ...common, id: 'wg-1', protocol: 'wireguard', port: 51820, wireguardSettings: {
      privateKey: 'synthetic-private', localAddress: ['10.0.0.2/32'], peerPublicKey: 'synthetic-public' } }
  : { ...common, id: 'ts-1', protocol: 'tailscale', address: '', port: 0,
      tailscaleSettings: { hostname: 'synthetic-phone', sourceTag: 'imported' } };
let disk = { servers: [base], subscriptions: [] } as UserConfig;
const test = window.__meshPolicyTest = { saved: [] as UserConfig[] };
mockIPC((command, payload) => {
  switch (command) {
    case 'config_get':
      return { success: true, data: structuredClone(disk) };
    case 'app_take_clean_exit_flag':
      return { success: true, data: false };
    case 'config_set_staged_pending':
      return { success: true, data: null };
    case 'config_save': {
      const args = payload as { config?: UserConfig; baseVersion?: string; hotOnly?: boolean };
      if (!args?.config || args.hotOnly !== true) throw new Error('Expected automatic config_save');
      const diskVersion = configBaseVersion(disk);
      if (args.baseVersion !== diskVersion) {
        return { success: true, data: { status: 'conflict', diskVersion } satisfies SaveOutcome };
      }
      disk = structuredClone(args.config);
      test.saved.push(disk);
      return { success: true, data: {
        status: 'saved', version: configBaseVersion(disk), config: structuredClone(disk),
      } satisfies SaveOutcome };
    }
    default: throw new Error('Unexpected IPC: ' + command);
  }
}, { shouldMockEvents: true });
// This fixture models no persisted account, independently of its synthetic peers.
api.server.tailscaleStateExists = async ids => Object.fromEntries(ids.map(id => [id, false]));
const peer = (name, ip) => ({ hostName: name, ip, online: true, exitNode: false,
  exitNodeOption: true, active: true });
const snapshot = { connected: true, statuses: [
  { serverId: 'ts-1', peers: [peer('Own-Peer', '100.1.1.1')] },
  { serverId: 'ts-2', peers: [peer('Other-Peer', '100.2.2.2')] },
] };
test.statusReads = 0;
api.server.tailscaleGetStatus = async () => { test.statusReads += 1; return snapshot; };
test.attachObserved = () => {
  const store = useAppStore.getState();
  store.setProxyStatus({ running: false, iosSystemVpn: 'ready', mainGeneration: 7 });
  store.setIosObservedTailscaleSnapshot({ ...snapshot, observedMainGeneration: 7 });
};
test.detachObserved = () => useAppStore.getState().setProxyStatus({ running: false, mainGeneration: 8 });
test.stageAuthority = () => useStagedConfigStore.setState({ entries: [{
  id: 'server:ts-1', kind: 'server', label: 'Changed authority', entityPath: ['servers', 'ts-1'],
  nextValue: { ...base, tailscaleSettings: { ...base.tailscaleSettings, controlUrl: 'https://b.example.test' } },
}] });
test.clearDraft = () => useStagedConfigStore.setState({ entries: [] });
test.androidStopped = () => {
  document.documentElement.dataset.mobileOs = 'android';
  test.detachObserved();
};
test.exitEmptyHint = i18n.t('ts.exitEmptyHint');
systemApi.listNetworkInterfaces = async () => [];
await useAppStore.getState().loadConfig();
useAppStore.getState().setProxyStatus(observed
  ? { running: false, iosSystemVpn: 'starting', mainGeneration: 7 }
  : { running: true, mainGeneration: 7 });
const kind = mode === 'node' ? 'node' : mode === 'wg' ? 'wg' : mode === 'ts-exit' ? 'ts-exit' : 'ts-settings';
const instanceId = useMobileFormStore.getState().open({ kind, serverId: base.id });
const Panel = mode === 'node' ? NodeFormPanel : mode === 'wg' ? WgPanel : mode === 'ts-exit' ? TsExitPanel : TsSettingsPanel;
createRoot(document.getElementById('root')).render(<main className="mobile-root"><Panel instanceId={instanceId} serverId={base.id} /></main>);
`;
let server: ViteDevServer;
let browser: Browser;
let origin: string;
const output = path.resolve(root, '../output/playwright');
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile mesh inbound policy consumers', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0, strictPort: false }, plugins: [{
      name: 'mesh-policy-mobile-browser-fixture',
      resolveId(id) { if (id === '/mesh-policy-mobile-fixture.tsx') return id; },
      load(id) { if (id === '/mesh-policy-mobile-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__mesh-policy', async (_req, res) => {
        const html = await vite.transformIndexHtml('/__mesh-policy', '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/mesh-policy-mobile-fixture.tsx"></script></html>');
        res.setHeader('Content-Type', 'text/html'); res.end(html);
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (typeof address !== 'object' || !address) throw new Error('Vite did not bind');
    origin = `http://127.0.0.1:${address.port}`;
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
    mkdirSync(output, { recursive: true });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  for (const mode of ['node', 'wg', 'ts'] as const) {
    it(`${mode} retains an explicit allowlist on save`, async () => {
      const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
      const pageErrors: string[] = [];
      page.on('pageerror', error => pageErrors.push(error.message));
      try {
        await page.goto(`${origin}/__mesh-policy?mode=${mode}`);
        await page.getByText('授权规则 1').waitFor();
        expect(await page.getByRole('switch', { name: '转发到局域网' }).count()).toBe(0);
        await page.locator('.m-form-foot .primary').click();
        await page.waitForFunction(() => (window as any).__meshPolicyTest.saved.length === 1);
        const saved = await page.evaluate(() => (window as any).__meshPolicyTest.saved[0] as UserConfig);
        expect(saved.servers).toHaveLength(1);
        expect(saved.servers[0].meshInboundPolicy).toEqual({ mode: 'allowlist', rules: [
          { sourceCidrs: ['10.0.0.2/32'], network: 'tcp', ports: ['443'], target: 'local' },
        ] });
        if (mode === 'ts') expect(saved.servers[0].tailscaleSettings?.sourceTag).toBe('imported');
        expect(pageErrors).toEqual([]);
      } finally { await page.close(); }
    }, 30_000);
  }

  for (const protocol of ['wireguard', 'openconnect', 'openvpn-client', 'masque-client'] as const) {
    it(`${protocol} opens with local services and saves explicitly enabled LAN destinations`, async () => {
      const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
      try {
        const mode = protocol === 'wireguard' ? 'wg' : 'node';
        await page.goto(`${origin}/__mesh-policy?mode=${mode}&protocol=${protocol}&lan`);
        await page.getByRole('button', { name: /隧道入站连接策略 · 本机全部端口/ }).click();
        const switcher = page.getByRole('switch', { name: '转发到局域网' });
        const destination = page.locator('input[id$="-mesh-lan-cidrs"]');
        expect(await switcher.getAttribute('aria-checked')).toBe('false');
        expect(await destination.count()).toBe(0);
        if (protocol === 'masque-client') {
          const name = zhCN.common.viewDetails.replace('{{title}}', zhCN.meshInbound.lanForward);
          await page.getByRole('button', { name, exact: true }).click();
          const details = page.getByRole('dialog', { name: zhCN.meshInbound.lanForward, exact: true });
          await details.getByText(zhCN.meshInbound.masqueLanForwardHint).waitFor();
          await details.getByRole('button', { name: zhCN.common.close, exact: true }).click();
        }
        await switcher.click();
        await destination.fill('192.168.1.0/24');
        await destination.press('End');
        await destination.pressSequentially(', fd12::/64');
        expect(await destination.inputValue()).toBe('192.168.1.0/24, fd12::/64');
        await page.locator('.m-form-foot .primary').click();
        await page.waitForFunction(() => (window as any).__meshPolicyTest.saved.length === 1);
        const saved = await page.evaluate(() => (window as any).__meshPolicyTest.saved[0] as UserConfig);
        expect(saved.servers[0].meshInboundPolicy).toEqual({
          mode: 'services', forward: true, targetCidrs: ['192.168.1.0/24', 'fd12::/64'],
        });
      } finally { await page.close(); }
    }, 30_000);
  }

  it('IKEv2 offers local services and preserves an existing downstream restriction', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      const nodeUrl = `${origin}/__mesh-policy?mode=node&protocol=ikev2-client`;
      await page.goto(nodeUrl + '&lan');
      await page.getByRole('button', { name: /隧道入站连接策略 · 本机全部端口/ }).click();
      expect(await page.getByRole('switch', { name: zhCN.meshInbound.lanForward }).count()).toBe(0);

      await page.goto(nodeUrl);
      await page.locator('#mnf-target-0').click();
      await page.getByRole('option', { name: zhCN.meshInbound.local, exact: true }).waitFor();
      expect(await page.getByRole('option', { name: zhCN.meshInbound.forward, exact: true }).count()).toBe(0);

      await page.goto(nodeUrl + '&legacy-forward');
      await page.getByText(zhCN.meshInbound.ikev2ForwardUnavailable).waitFor();
      const destination = page.locator('#mnf-dest-0');
      expect(await destination.inputValue()).toBe('10.90.0.0/24');
      expect(await destination.getAttribute('readonly')).not.toBeNull();
      await page.locator('.m-form-foot .primary').click();
      await page.waitForFunction(() => (window as any).__meshPolicyTest.saved.length === 1);
      const saved = await page.evaluate(() => (window as any).__meshPolicyTest.saved[0] as UserConfig);
      expect(saved.servers[0].meshRoutes).toEqual(['10.88.0.0/24']);
      expect(saved.servers[0].meshInboundPolicy).toEqual({ mode: 'allowlist', rules: [
        { sourceCidrs: ['10.0.0.2/32'], network: 'tcp', ports: ['443'], target: 'forward', targetCidrs: ['10.90.0.0/24'] },
      ] });
    } finally { await page.close(); }
  }, 30_000);

  for (const [width, height, scale, tag] of [[320, 640, 2, '320-font2'], [390, 844, 1, '390'], [1040, 760, 1, '1040']] as const) {
    it(`TS allowlist layout ${tag}: fields and boundary remain readable without horizontal overflow`, async () => {
      const page = await browser.newPage({ viewport: { width, height }, locale: 'zh-CN' });
      try {
        await page.goto(`${origin}/__mesh-policy?mode=ts`);
        await page.evaluate(scale => document.documentElement.style.setProperty('--font-scale', String(scale)), scale);
        const section = page.locator('.m-form-body').getByText('授权规则 1');
        await section.waitFor();
        await (width === 1040 ? page.locator('#mts-ports-0') : section).scrollIntoViewIfNeeded();
        const name = zhCN.common.viewDetails.replace('{{title}}', zhCN.meshInbound.title);
        await page.getByRole('button', { name, exact: true }).click();
        const details = page.getByRole('dialog', { name: zhCN.meshInbound.title, exact: true });
        expect(await details.getByText(zhCN.meshInbound.tsBoundary, { exact: false }).count()).toBe(1);
        await details.getByRole('button', { name: zhCN.common.close, exact: true }).click();
        const geometry = await page.evaluate(() => ({
          bodyScrollWidth: document.body.scrollWidth, viewportWidth: window.innerWidth,
          panelScrollWidth: document.querySelector('.m-form-panel')?.scrollWidth,
          panelWidth: document.querySelector('.m-form-panel')?.clientWidth,
          headingVisible: (document.querySelector('.m-form-head')?.getBoundingClientRect().top ?? -1) >= 0,
          rootFontSize: getComputedStyle(document.documentElement).fontSize,
          gridColumns: getComputedStyle(document.querySelector('.m-mesh-policy-fields')!).gridTemplateColumns.split(' ').length,
          groupTitleAlign: getComputedStyle(document.querySelector('.m-form-group-h > span')!).textAlign,
        }));
        expect(geometry.bodyScrollWidth).toBeLessThanOrEqual(geometry.viewportWidth);
        expect(geometry.panelScrollWidth ?? Number.POSITIVE_INFINITY).toBeLessThanOrEqual(geometry.panelWidth ?? 0);
        expect(geometry.headingVisible).toBe(true);
        expect(geometry.rootFontSize).toBe(`${16 * scale}px`);
        expect(geometry.gridColumns).toBe(width === 1040 ? 2 : 1);
        expect(geometry.groupTitleAlign).toBe('start');
        await page.screenshot({ path: path.join(output, `integration-mesh-policy-${tag}.png`) });
      } finally { await page.close(); }
    }, 30_000);
  }

  for (const mode of ['ts', 'ts-exit'] as const) {
    it(`${mode} only offers peers from the selected TS endpoint`, async () => {
      const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
      try {
        await page.goto(`${origin}/__mesh-policy?mode=${mode}`);
        await page.waitForFunction(() => document.querySelector('select option[value="100.1.1.1"]'), undefined, { timeout: 5_000 });
        const choices = await page.locator('select option').allTextContents();
        expect(choices.some((text) => text.includes('Own-Peer'))).toBe(true);
        expect(choices.some((text) => text.includes('Other-Peer'))).toBe(false);
      } finally { await page.close(); }
    }, 30_000);
  }

  it('mounted forms only reuse an observed snapshot for the unchanged tailnet', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, locale: 'zh-CN' });
    try {
      for (const mode of ['ts', 'ts-exit']) {
        await page.goto(`${origin}/__mesh-policy?mode=${mode}&observed`);
        await page.locator('.m-form-panel').waitFor();
        await page.evaluate(() => (window as any).__meshPolicyTest.attachObserved());
        await page.waitForFunction(() => document.querySelector('select option[value="100.1.1.1"]'));
        expect(await page.locator('select option[value="100.2.2.2"]').count()).toBe(0);
        expect(await page.evaluate(() => (window as any).__meshPolicyTest.statusReads)).toBe(0);
        await page.locator('select:has(option[value="100.1.1.1"]) + [role="combobox"]').click();
        await page.getByRole('option', { name: /Own-Peer/ }).click();
        expect(await page.locator('select option:checked[value="100.1.1.1"]').count()).toBe(1);
        await page.evaluate(() => (window as any).__meshPolicyTest.stageAuthority());
        await page.waitForFunction(() => !document.querySelector('select option[value="100.1.1.1"]'), undefined, { timeout: 5_000 });
        expect(await page.locator('select option:checked[value="100.1.1.1"]').count()).toBe(0);
        await page.evaluate(() => (window as any).__meshPolicyTest.clearDraft());
        await page.waitForFunction(() => document.querySelector('select option[value="100.1.1.1"]'), undefined, { timeout: 5_000 });
        await page.evaluate(() => (window as any).__meshPolicyTest.androidStopped());
        const hint = await page.evaluate(() => (window as any).__meshPolicyTest.exitEmptyHint);
        await page.getByText(hint, { exact: true }).waitFor({ timeout: 5_000 });
        expect(await page.locator('select option[value="100.1.1.1"]').count()).toBe(0);
      }
    } finally { await page.close(); }
  }, 30_000);
});
