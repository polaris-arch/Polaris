import path from 'node:path';
import { chromium, type Browser, type Page } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import enUS from '@/i18n/locales/en-US.json';
import zhCN from '@/i18n/locales/zh-CN.json';
import zhTW from '@/i18n/locales/zh-TW.json';
import ru from '@/i18n/locales/ru.json';
import fa from '@/i18n/locales/fa.json';
const root = path.resolve(import.meta.dirname, '../../../..');
const entry = `
import React, {useLayoutEffect} from 'react';
import {flushSync} from 'react-dom';
import { createRoot } from 'react-dom/client';
import SettingsTun from '/src/components/screens/settings/SettingsTun';
import { useConfig } from '/src/components/screens/settings/use-config';
import { useAppStore, useEffectiveConfig } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { configBaseVersion } from '/src/lib/staged-config';
import { api } from '/src/ipc';
import i18n, { i18nReady, syncLanguageChoice } from '/src/i18n';
await i18nReady; await i18n.changeLanguage('en-US');
const config={servers:[],trafficRules:[],appRules:[],bypassLANList:[],tunConfig:{inboundExcludeCidrs:[],macFilterList:[],mtu:1500},dnsConfig:{},neighborDomains:[]};
const test=window.__n1={ready:false,commits:0,calls:[],pending:[],conflictCalls:0,conflictPending:[],writes:[],replies:[],hold:false};
test.language=syncLanguageChoice;
test.mtuWrites=[];
test.externalMtu=(mtu)=>useAppStore.setState(s=>({config:{...s.config,tunConfig:{...s.config.tunConfig,mtu}}}));
api.config.tunExclusionPreview=()=>{test.calls.push(structuredClone(useAppStore.getState().config));return new Promise(resolve=>test.pending.push(resolve));};
test.meshReads=0;
test.generation=(mainGeneration, uptime=0)=>useAppStore.setState({proxyStatus:{running:true,startTime:1,mainGeneration,uptime}});
api.config.meshRouteReport=async()=>{test.meshReads++;return null;};
api.config.tunnelConflictReport=()=>{test.conflictCalls++;return new Promise((resolve,reject)=>test.conflictPending.push({resolve,reject}));};api.config.coexSnapshot=async()=>null;api.config.setStagedPending=async()=>{};
useAppStore.setState({config,servers:[],proxyStatus:{running:false},tailscaleStatuses:{}});
useStagedConfigStore.setState({enabled:true,entries:[],baseline:config});
let disk=config; let configChanged;
api.config.get=async()=>{
  if (test.holdRead) {
    test.holdRead=false;
    await new Promise(resolve=>{test.releaseRead=resolve;});
  }
  return disk;
};
api.config.onChangedReady=async listener=>{configChanged=listener;return ()=>{configChanged=undefined;};};
api.config.save=async (candidate,deferRestart,baseVersion,autoApply,hotOnly)=>{
  if (baseVersion!==configBaseVersion(disk)) return {status:'conflict'};
  if (!hotOnly) throw new Error('Expected native hot admission');
  test.writes.push(candidate.tunConfig.inboundExcludeCidrs);
  const outcome=test.hold ? await new Promise(resolve=>test.replies.push(resolve)) : 'saved';
  if (outcome!=='saved') return {status:outcome};
  disk=candidate;
  if (!test.hold) configChanged?.();
  return {status:'saved',config:disk,version:configBaseVersion(disk),savedOffline:true};
};
test.publish=()=>configChanged?.();
test.disk=()=>disk;
test.external=(entries)=>{disk={...disk,tunConfig:{...disk.tunConfig,inboundExcludeCidrs:entries}};};
test.peer=()=>useAppStore.setState({tailscaleStatuses:{mesh:{tailscaleIPs:['100.64.0.1'],details:{userGroups:[{peers:[{details:{tailscaleIPs:['100.64.0.2']}}]}]},peers:[]}}});
test.stage=()=>flushSync(()=>useStagedConfigStore.getState().stage({id:'selected',kind:'setting',label:'selected',entityPath:['selectedServerId'],nextValue:'mesh'}));
test.save=()=>{useAppStore.setState({config:{...config,selectedServerId:'mesh'}});useStagedConfigStore.setState({entries:[]});};
test.fake=()=>useAppStore.setState({config:{...useAppStore.getState().config,dnsDefaults:{strategy:'fakeip'},enableFakeIP:true}});
async function update(patch){
  test.writes.push(patch.tunConfig?.inboundExcludeCidrs);
  if (patch.tunConfig) test.mtuWrites.push({
    mtu: patch.tunConfig.mtu ?? null,
    present: Object.hasOwn(patch.tunConfig, 'mtu'),
  });
  useAppStore.setState(state=>({config:{...state.config,...patch}}));
}
function App(){const config=useEffectiveConfig();useLayoutEffect(()=>{test.commits++;test.ready=true;return()=>{test.ready=false;};});return <SettingsTun config={config} update={update}/>;}
function ProductionEditor(){const {config, update, loading}=useConfig();useLayoutEffect(()=>{if (!loading) test.ready=true;},[loading]);return config && <SettingsTun config={config} update={update}/>;}
let root=createRoot(document.getElementById('root'));root.render(location.search ? <ProductionEditor/> : <App/>);
test.unmount=()=>root.unmount();
test.mount=()=>{root=createRoot(document.getElementById('root'));root.render(<App/>);};
test.restart=(startTime)=>useAppStore.setState({proxyStatus:{running:true,startTime}});
`;
let server: ViteDevServer; let browser: Browser; let origin: string;

async function openFixture(page: Page, pageErrors: string[], query = '') {
  const moduleFailure = new Promise<never>((_resolve, reject) => {
    page.on('pageerror', (error) => { pageErrors.push(error.message); reject(error); });
  });
  // Navigation does not wait for the async module/i18n bootstrap or React commit.
  // A module error must fail with its real cause instead of an undefined global.
  await Promise.race([
    (async () => {
      await page.goto(origin + '/__n1' + query);
      await page.waitForFunction(() => (window as any).__n1?.ready === true);
    })(),
    moduleFailure,
  ]);
}

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('N1 real component transaction regressions', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'n1-component-fixture', resolveId(id) { if (id === '/n1-fixture.tsx') return id; },
      load(id) { if (id === '/n1-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__n1', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__n1', '<html lang="en-US"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/n1-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (typeof address !== 'object' || !address) throw new Error('Vite did not bind');
    origin = `http://127.0.0.1:${address.port}`;
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  it('desktop MTU only writes a changed normalized value on blur', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    try {
      await page.route(/^https?:\/\/(?!127\.0\.0\.1(?=[:/]))/, (route) => route.abort('blockedbyclient'));
      await openFixture(page, pageErrors);
      const mtu = page.getByRole('textbox', { name: 'MTU', exact: true });
      const writes = () => page.evaluate(() => (window as any).__n1.mtuWrites);
      expect(await mtu.inputValue()).toBe('1500');
      await mtu.focus();
      await page.keyboard.press('Tab');
      expect(await mtu.evaluate(input => input !== input.ownerDocument.activeElement)).toBe(true);
      expect(await writes()).toEqual([]);

      await mtu.fill(' 01500 ');
      await mtu.press('Enter');
      expect(await writes()).toEqual([]);

      await mtu.fill('invalid');
      await mtu.press('Tab');
      expect(await mtu.getAttribute('aria-invalid')).toBe('true');
      expect(await writes()).toEqual([]);

      await mtu.fill('1450');
      await mtu.press('Enter');
      expect(await mtu.getAttribute('aria-invalid')).toBe(null);
      expect(await writes()).toEqual([{ mtu: 1450, present: true }]);

      await mtu.fill('');
      await mtu.press('Tab');
      expect(await mtu.inputValue()).toBe('');
      await mtu.focus();
      await page.keyboard.press('Tab');
      const expected = [{ mtu: 1450, present: true }, { mtu: null, present: false }];
      expect(await writes()).toEqual(expected);

      await page.evaluate(() => (window as any).__n1.externalMtu(1492));
      await page.waitForFunction(() => (document.querySelector('#tun-mtu') as HTMLInputElement)?.value === '1492');
      await mtu.focus();
      await page.keyboard.press('Tab');
      expect(await writes()).toEqual(expected);
      expect(pageErrors).toEqual([]);
    } finally {
      await page.close();
    }
  });

  it('shows Linux inbound guidance until the current preview reports the ignored ranges', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    try {
      await openFixture(page, pageErrors);
      await page.addStyleTag({ path: path.join(root, 'src/styles/components.css') });
      await page.evaluate(() => {
        document.documentElement.dataset.os = 'lin';
        (window as any).__n1.restart(1);
      });
      const fold = page.locator('#fold-inbound-exclude');
      const editorWarning = fold.locator('#inbound-lin-warn');
      await fold.locator('summary').click();
      await editorWarning.waitFor({ state: 'visible' });

      await page.waitForFunction(() => (window as any).__n1.pending.length > 0);
      const emptyPreviewRequests = await page.evaluate(() => {
        const pending = (window as any).__n1.pending;
        pending.at(-1)({ tunActive: true, effective: [], notes: [] });
        return pending.length;
      });
      await page.getByText('No ranges are excluded in this preview.', { exact: true }).waitFor();
      expect(await editorWarning.isVisible()).toBe(true);

      await fold.getByRole('button', { name: 'Add Subnet' }).click();
      const row = fold.getByRole('textbox', { name: 'CIDR' });
      await row.fill('192.0.2.0/24');
      await row.press('Enter');
      await page.waitForFunction(() =>
        (window as any).__n1.calls.at(-1)?.tunConfig.inboundExcludeCidrs[0] === '192.0.2.0/24');
      await page.waitForFunction((previous) => (window as any).__n1.pending.length > previous, emptyPreviewRequests);
      expect(await editorWarning.isVisible()).toBe(true);

      const nextPreview = async (startTime: number) => {
        const previous = await page.evaluate(() => (window as any).__n1.pending.length);
        await page.evaluate((time) => (window as any).__n1.restart(time), startTime);
        await page.waitForFunction((count) => (window as any).__n1.pending.length > count, previous);
      };
      const legacy = 'Linux：已忽略 1 条声明段。';
      const other = 'Another exclusion was dropped';
      await page.evaluate(([legacy, other]) => (window as any).__n1.pending.at(-1)({
        tunActive: true, effective: [], notes: [
          { level: 'warn', message: legacy }, { level: 'warn', message: other },
        ],
      }), [legacy, other]);
      await page.getByText('Additional TUN exclusion notice. See diagnostics for details.', { exact: true }).first().waitFor();
      expect(await page.getByText(legacy, { exact: true }).count()).toBe(0);
      expect(await page.getByText(other, { exact: true }).count()).toBe(0);
      expect(await editorWarning.isVisible()).toBe(true);

      await nextPreview(2);
      await page.evaluate(([legacy, other]) => (window as any).__n1.pending.at(-1)({
        tunActive: true, effective: [], notes: [
          { level: 'warn', message: legacy, linuxIgnoredInboundCount: 1 },
          { level: 'warn', message: other },
        ],
      }), [legacy, other]);
      for (const [language, guidance, count] of [
        ['en-US', 'Linux saves this setting', 'Configured ranges ignored: 1.'],
        ['zh-CN', 'Linux 会保存此设置', '已忽略 1 条声明网段。'],
        ['zh-TW', 'Linux 會儲存此設定', '已忽略 1 條宣告網段。'],
        ['ru', 'Linux сохраняет эту настройку', 'Число проигнорированных диапазонов: 1.'],
        ['fa', 'لینوکس این تنظیم را ذخیره می‌کند', 'تعداد محدوده‌های نادیده‌گرفته‌شده: 1.'],
      ]) {
        await page.evaluate((locale) => (window as any).__n1.language(locale), language);
        const localizedWarning = page.getByText(count);
        await localizedWarning.waitFor();
        expect(await localizedWarning.textContent()).toContain(guidance);
        expect(await page.getByText(other, { exact: true }).count()).toBe(0);
        expect(await page.getByText(legacy, { exact: true }).isVisible()).toBe(false);
        expect(await editorWarning.isVisible()).toBe(false);
      }
      await page.evaluate(() => (window as any).__n1.language('en-US'));
      const ignored = page.getByText('Configured ranges ignored: 1.');
      await ignored.waitFor();
      expect(await row.inputValue()).toBe('192.0.2.0/24');
      await fold.locator('summary').click();
      expect(await ignored.isVisible()).toBe(true);
      await fold.locator('summary').click();

      await nextPreview(3);
      await editorWarning.waitFor({ state: 'visible' });
      expect(await ignored.isVisible()).toBe(false);
      await page.evaluate(() => (window as any).__n1.pending.at(-1)({ tunActive: false, effective: [], notes: [] }));
      await page.getByText('TUN is not enabled in this configuration; exclusions do not apply.', { exact: true }).waitFor();
      expect(await editorWarning.isVisible()).toBe(true);
    } finally { await page.close(); expect(pageErrors).toEqual([]); }
  }, 10_000);

  it('renders typed exclusion notices, counts and IPv4/IPv6 ranges in all five languages', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    const cidrs = ['192.0.2.0/24', '2001:db8::/48'];
    const cases = [
      ['inboundLoopback', 'previewInboundLoopback'],
      ['invalidInbound', 'previewInvalidInbound'],
      ['meshOverlap', 'previewMeshOverlap'],
      ['macLanOverlap', 'previewMacLanOverlap'],
      ['customRuleOverlap', 'previewCustomRuleOverlap'],
      ['invalidLanBypass', 'previewInvalidLanBypass'],
      ['lanBypassLoopback', 'previewLanBypassLoopback'],
    ] as const;
    const originals = '这里只能出现在原始日志';
    try {
      await openFixture(page, pageErrors);
      await page.waitForFunction(() => (window as any).__n1.pending.length > 0);
      await page.evaluate(({ cases, cidrs, originals }) => (window as any).__n1.pending.at(-1)({
        tunActive: true, effective: [], notes: [
          ...cases.map(([reason]) => ({ level: 'warn', message: originals, exclusion: { reason, count: 2, cidrs } })),
          { level: 'warn', message: originals, exclusion: { reason: 'linuxIgnoredInbound', count: 2, cidrs: [] } },
          { level: 'warn', message: originals, exclusion: { reason: 'futureReason', count: 2, cidrs: [] } },
        ],
      }), { cases, cidrs, originals });
      for (const [language, resources] of [
        ['en-US', enUS], ['zh-CN', zhCN], ['zh-TW', zhTW], ['ru', ru], ['fa', fa],
      ] as const) {
        await page.evaluate(locale => (window as any).__n1.language(locale), language);
        const messages = resources.settings.tun;
        const ranges = new Intl.ListFormat(language).format(cidrs.map(cidr => `\u2066${cidr}\u2069`));
        const n = new Intl.NumberFormat(language).format(2);
        for (const [, key] of cases) {
          const message = messages[key].replace('{{n}}', n).replace('{{cidrs}}', ranges);
          await page.getByText(message, { exact: true }).waitFor();
        }
        const ignored = messages.inboundLinuxIgnoredCount.replace('{{n}}', '2');
        await page.getByText(`${messages.inboundLinuxNote} ${ignored}`, { exact: true }).waitFor();
        await page.getByText(messages.previewUnknownNotice, { exact: true }).waitFor();
        expect(await page.getByText(originals).count()).toBe(0);
      }
    } finally { await page.close(); expect(pageErrors).toEqual([]); }
  }, 15_000);

  it('submits only the completed desktop TUN list on blur, Enter or delete', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    try {
      await openFixture(page, pageErrors);
      const fold = page.locator('#fold-inbound-exclude');
      const rows = fold.getByRole('textbox', { name: 'CIDR' });
      const add = fold.getByRole('button', { name: 'Add Subnet' });
      const writes = () => page.evaluate(() => (window as any).__n1.writes);
      await fold.locator('summary').click();
      await add.click();
      await add.click();
      expect(await rows.count()).toBe(1);
      await rows.first().pressSequentially('192.0.2.0/24');
      await rows.first().dispatchEvent('keydown', { key: 'Enter', isComposing: true });
      expect(await rows.first().evaluate(input => input === document.activeElement)).toBe(true);
      expect(await writes()).toHaveLength(0);

      await rows.first().press('Tab');
      expect(await rows.first().evaluate(input => input === document.activeElement)).toBe(false);
      expect(await writes()).toEqual([['192.0.2.0/24']]);
      await add.click();
      expect(await rows.count()).toBe(2);
      await rows.last().fill('198.51.100.0/24');
      await rows.last().press('Enter');
      expect(await writes()).toEqual([['192.0.2.0/24'], ['192.0.2.0/24', '198.51.100.0/24']]);

      await rows.last().fill('203.0.113.0/24');
      await fold.getByRole('button', { name: 'Delete' }).first().click();
      expect(await writes()).toEqual([
        ['192.0.2.0/24'], ['192.0.2.0/24', '198.51.100.0/24'], ['198.51.100.0/24'],
      ]);
      expect(await rows.first().inputValue()).toBe('203.0.113.0/24');
      const saved = await writes();
      await rows.first().fill('192.0.2.0/24');
      await page.evaluate(() => (window as any).__n1.unmount());
      expect(await writes()).toEqual(saved);
    } finally { await page.close(); expect(pageErrors).toEqual([]); }
  });

  it.each(['in-flight', 'before publication'])('keeps the desktop TUN deletion %s', async (timing) => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    try {
      await openFixture(page, pageErrors, '?list');
      await page.evaluate(() => { (window as any).__n1.hold = true; });
      const fold = page.locator('#fold-inbound-exclude');
      await fold.locator('summary').click();
      await fold.getByRole('button', { name: 'Add Subnet' }).click();
      const row = fold.getByRole('textbox', { name: 'CIDR' });
      await row.fill('192.0.2.0/24');
      await row.press('Enter');
      await page.waitForFunction(() => (window as any).__n1.replies.length === 1);
      if (timing === 'before publication') {
        await page.evaluate(() => { const t = (window as any).__n1; t.holdRead = true; t.replies[0]('saved'); });
        await page.waitForFunction(() => !!(window as any).__n1.releaseRead);
      }
      await fold.getByRole('button', { name: 'Delete' }).click();
      expect(await row.count()).toBe(0);
      if (timing === 'in-flight') await page.evaluate(() => (window as any).__n1.replies[0]('saved'));
      await page.waitForFunction(() => (window as any).__n1.replies.length === 2);
      await page.evaluate(() => { const t = (window as any).__n1; t.publish(); t.releaseRead?.(); });
      expect(await row.count()).toBe(0);
      await page.evaluate(() => (window as any).__n1.replies[1]('saved'));
      await page.waitForFunction(() => (window as any).__n1.disk().tunConfig.inboundExcludeCidrs.length === 0);
      await page.evaluate(() => (window as any).__n1.publish());
      expect(await page.evaluate(() => (window as any).__n1.writes)).toEqual([['192.0.2.0/24'], []]);
      expect(await row.count()).toBe(0);
    } finally { await page.close(); expect(pageErrors).toEqual([]); }
  });

  it('takes the first authoritative desktop read even if it already contains an external save', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    try {
      await openFixture(page, pageErrors, '?list');
      await page.evaluate(() => { (window as any).__n1.hold = true; });
      const fold = page.locator('#fold-inbound-exclude');
      await fold.locator('summary').click();
      await fold.getByRole('button', { name: 'Add Subnet' }).click();
      const row = fold.getByRole('textbox', { name: 'CIDR' });
      await row.fill('192.0.2.0/24');
      await row.press('Enter');
      await page.waitForFunction(() => (window as any).__n1.replies.length === 1);
      await page.evaluate(() => { const t = (window as any).__n1; t.holdRead = true; t.replies[0]('saved'); });
      await page.waitForFunction(() => !!(window as any).__n1.releaseRead);
      expect(await row.inputValue()).toBe('192.0.2.0/24');
      await page.evaluate(() => {
        const t = (window as any).__n1;
        t.external(['198.51.100.0/24']);
        t.releaseRead();
      });
      await page.waitForFunction(() =>
        document.querySelector<HTMLInputElement>('#fold-inbound-exclude input')?.value === '198.51.100.0/24');
      expect(await page.evaluate(() => (window as any).__n1.writes)).toEqual([['192.0.2.0/24']]);
    } finally { await page.close(); expect(pageErrors).toEqual([]); }
  }, 15_000);

  it('peer-only observations and saved inputs invalidate, staged-only edits do not hide the eventual commit',async()=>{
    const page=await browser.newPage();
    const pageErrors: string[] = [];
    try{
      await openFixture(page, pageErrors);
      await page.waitForFunction(()=>(window as any).__n1.calls.length===1);
      await page.evaluate(()=>(window as any).__n1.peer());
      await page.waitForFunction(()=>(window as any).__n1.calls.length===2);
      const commitsBefore = await page.evaluate<number>(() => (window as any).__n1.commits);
      await page.evaluate(()=>(window as any).__n1.stage());
      await page.waitForFunction((before) => (window as any).__n1.commits > before, commitsBefore);
      expect(await page.evaluate(()=>(window as any).__n1.calls.length)).toBe(2);
      await page.evaluate(()=>(window as any).__n1.save());
      await page.waitForFunction(()=>(window as any).__n1.calls.length===3);
      expect(await page.evaluate(()=>(window as any).__n1.calls[2].selectedServerId)).toBe('mesh');
      await page.evaluate(()=>(window as any).__n1.fake());
      await page.waitForFunction(()=>(window as any).__n1.calls.length===4);
      // Resolve older and newer requests in reverse; cancellation belongs to the real component effect.
      await page.evaluate(()=>{const t=(window as any).__n1;
        t.pending[3]({tunActive:true,effective:['198.51.100.0/24'],notes:[]});
        t.pending[0]({tunActive:true,effective:['203.0.113.0/24'],notes:[]});
      });
      await page.getByText('198.51.100.0/24', {exact: true}).waitFor();
      expect(await page.locator('.cidr-eff-list').textContent()).not.toContain('203.0.113.0/24');
    }finally{await page.close();expect(pageErrors).toEqual([]);}
  });

  it('refreshes mesh evidence when a new generation reuses the start time', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    try {
      await openFixture(page, pageErrors);
      await page.evaluate(() => (window as any).__n1.generation(1));
      await page.waitForFunction(() => (window as any).__n1.meshReads >= 2);
      const before = await page.evaluate(() => (window as any).__n1.meshReads);
      await page.evaluate(() => (window as any).__n1.generation(2));
      await page.waitForFunction(n => (window as any).__n1.meshReads > n, before, { timeout: 5000 });
      await page.evaluate(() => (window as any).__n1.generation(2, 10));
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      expect(await page.evaluate(() => (window as any).__n1.meshReads)).toBe(before + 1);
      expect(pageErrors).toEqual([]);
    } finally {
      await page.close();
    }
  });

  it('the foreign-tunnel snapshot can be reread after background completion, failure, a new running generation, and remount', async () => {
    const page = await browser.newPage();
    const pageErrors: string[] = [];
    try {
      await openFixture(page, pageErrors);
      const block = page.getByTestId('tunnel-conflict-report');
      await page.waitForFunction(() => (window as any).__n1.conflictCalls === 1);
      expect(await block.getByRole('button').isDisabled()).toBe(true);
      await page.evaluate(() => (window as any).__n1.conflictPending[0].resolve({ status: 'notProbed' }));
      await page.waitForFunction(() => !document.querySelector('[data-testid="tunnel-conflict-report"] button')?.hasAttribute('disabled'));
      await block.getByRole('button').click();
      await page.waitForFunction(() => (window as any).__n1.conflictCalls === 2);
      await page.evaluate(() => (window as any).__n1.conflictPending[1].reject(new Error('read failed')));
      await page.waitForFunction(() => !document.querySelector('[data-testid="tunnel-conflict-report"] button')?.hasAttribute('disabled'));
      await block.getByRole('button').click();
      await page.waitForFunction(() => (window as any).__n1.conflictCalls === 3);
      await page.evaluate(() => (window as any).__n1.conflictPending[2].resolve({ status: 'probeFailed', error: 'current snapshot' }));
      await page.waitForFunction(() => document.querySelector('[data-testid="tunnel-conflict-report"]')?.textContent?.includes('current snapshot'));
      // running remains true on the second generation, so startTime must invalidate.
      await page.evaluate(() => (window as any).__n1.restart(1));
      await page.waitForFunction(() => (window as any).__n1.conflictCalls === 4);
      await page.evaluate(() => (window as any).__n1.restart(2));
      await page.waitForFunction(() => (window as any).__n1.conflictCalls === 5);
      await page.evaluate(() => { const t = (window as any).__n1;
        t.conflictPending[4].resolve({ status: 'probeFailed', error: 'new generation' });
        t.conflictPending[3].resolve({ status: 'probeFailed', error: 'stale generation' });
      });
      await page.waitForFunction(() => document.querySelector('[data-testid="tunnel-conflict-report"]')?.textContent?.includes('new generation'));
      expect(await block.textContent()).not.toContain('stale generation');
      await block.getByRole('button').click();
      await page.waitForFunction(() => (window as any).__n1.conflictCalls === 6);
      await page.evaluate(() => { const t = (window as any).__n1;t.unmount();t.conflictPending[5].resolve({ status: 'probeFailed', error: 'after unmount' });t.mount(); });
      await page.waitForFunction(() => (window as any).__n1.conflictCalls === 7);
      await page.evaluate(() => (window as any).__n1.conflictPending[6].resolve({ status: 'notProbed' }));
      await page.waitForFunction(() => !document.querySelector('[data-testid="tunnel-conflict-report"] button')?.hasAttribute('disabled'));
      expect(await block.textContent()).not.toContain('after unmount');
    } finally { await page.close(); expect(pageErrors).toEqual([]); }
  });
});
