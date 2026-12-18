import path from 'node:path';
import type { Browser, Page } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

// Mount both production screens and retain the real app-store actions and readback.
const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { MobileApp } from '/src/mobile/MobileApp';
import { MobileHomeScreen } from '/src/mobile/home/MobileHomeScreen';
import { MobileNodesScreen } from '/src/mobile/nodes/MobileNodesScreen';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { useAppStore, getEffectiveConfig } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { api } from '/src/ipc';
import { configApi } from '/src/ipc/api/config';
import { IpcError } from '/src/ipc/ipc-client';
import { windowApi } from '/src/ipc/api/system';
import { setToastImpl } from '/src/lib/error-handler';
import { handleProxyErrorEvent } from '/src/domain/proxy-error-routing';
import i18n, { i18nReady } from '/src/i18n';
import zhCN from '/src/i18n/locales/zh-CN.json';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/redesign.css';
await i18nReady;
i18n.addResourceBundle('zh-CN','translation',zhCN,true,true); await i18n.changeLanguage('zh-CN');
const params=new URLSearchParams(location.search);
const iosRecovery=params.has('iosRecovery');
const iosObservation=params.has('iosObservation');
if(iosRecovery||iosObservation) document.documentElement.dataset.mobileOs='ios';
const selected=params.get('selected')||'node-a';
const intent=params.get('intent')||'auto';
const servers=['a','b'].map(id=>({id:'node-'+id,name:(params.get('names')||'Fixture')+' '+id,protocol:'socks',address:'fixture.invalid',port:1}));
let disk={selectedServerId:selected,proxyMode:'smart',servers,subscriptions:[]};
if(intent!=='manual') disk.selectionIntent=intent==='null'?null:intent==='false'?false:intent==='empty'?'':intent==='unknown'?{mode:'future',scope:'unknown'}:{mode:'auto',scope:'subscription',subscriptionId:'sub-a'};
let commandGate,readGate,proxyActionGate;
let proxyRunning=false;
let mainGeneration=iosObservation?7:undefined, actualServerId;
let errorCode=iosRecovery?'IOS_PREVIOUS_OPERATION_UNCONFIRMED':undefined;
let iosSystemVpn,nativeError,iosMeasurement;
const fixture=window.__manual={trace:[],messages:[],proxyActions:[],legacyStarts:[],armed:false,switchStatus:'notRunning',failCommand:false,failRead:false,holdCommand:false,holdRead:false,
 state:()=>({config:useAppStore.getState().config,selected:useAppStore.getState().selectedServerId}),
 effective:()=>getEffectiveConfig(),disk:()=>disk,releaseCommand:()=>commandGate?.(),releaseRead:()=>readGate?.(),
 releaseProxyAction:error=>proxyActionGate(error),
 missingConfig(){useAppStore.setState({config:null});},
 publish(config){disk=config;useAppStore.setState({config,servers:config.servers,selectedServerId:config.selectedServerId});},
 draft(value){useStagedConfigStore.setState({enabled:true,hydrated:true,baseline:disk,entries:[{id:'intent-draft',kind:'setting',entityPath:['selectionIntent'],nextValue:value,label:'intent fixture'}]});},
 begin(){fixture.trace=[];fixture.armed=true;},
 emitSwitchRejection(intent){handleProxyErrorEvent({errorCode:'RUNTIME_SELECTION_REJECTED',errorParams:{selectionIntentGeneration:intent}},{t:i18n.t,refreshProxyStatus:async()=>{}});}};
api.server.switch=async id=>{
 fixture.trace.push(['switch',id]);
 if(fixture.holdCommand){fixture.holdCommand=false;await new Promise(resolve=>commandGate=resolve);}
 if(fixture.failCommand) throw Error('command rejected');
 disk={...disk,selectedServerId:id,readbackMarker:fixture.trace.length};delete disk.selectionIntent;
 return {status:fixture.switchStatus,selectionIntentGeneration:fixture.switchIntent};
};
configApi.get=async()=>{
 if(fixture.armed){
  fixture.trace.push(['get']);
  if(fixture.holdRead){fixture.holdRead=false;await new Promise(resolve=>readGate=resolve);}
  if(fixture.failRead) throw Error('readback failed');
 }
 return structuredClone(disk);
};
configApi.onChanged=()=>()=>{};
windowApi.startupConfigFlags=async()=>({});
api.config.meshRouteReport=async()=>null;
api.stats.onStatsUpdated=()=>()=>{};
api.stats.onConnectionsDetail=callback=>{
 fixture.detail=callback;
 return ()=>{fixture.detail=null;};
};
api.stats.subscribe=async()=>{};api.stats.unsubscribe=async()=>{};
const runProxyAction=async(action)=>{
 fixture.proxyActions.push(action);
 try {
  await new Promise((resolve,reject)=>{
   proxyActionGate=error=>{
    if(!error) resolve();
    else if(typeof error==='string') reject(new Error(error));
    else reject(new IpcError('proxy_remove_ios_vpn_profile','private fixture diagnostic',error.code));
   };
   fixture.pendingProxyAction=action;
  });
  proxyRunning=action==='start';
  if(action==='stop') iosSystemVpn=undefined;
 } finally { fixture.pendingProxyAction=null; }
};
api.proxy.start=legacy=>{fixture.legacyStarts.push(legacy===true);return runProxyAction('start');};
api.proxy.stop=()=>runProxyAction('stop');
api.proxy.getStatus=async()=>{
 fixture.statusReads=(fixture.statusReads??0)+1;
 if(fixture.failStatus) throw Error('status refresh unavailable');
 return {running:proxyRunning,mainGeneration,actualServerId,starting:false,errorCode,iosSystemVpn,iosMeasurement,error:nativeError};
};
fixture.setIosStatus=(phase,error,confirmedId)=>{iosSystemVpn=phase;nativeError=error;iosMeasurement=confirmedId?{epoch:'fixture-stop',serverId:confirmedId}:undefined;return useAppStore.getState().refreshProxyStatus();};
fixture.adoptIos=()=>{
 proxyRunning=true;mainGeneration=8;actualServerId='node-b';
 return fixture.setIosStatus(undefined);
};
fixture.ipInfo=value=>useAppStore.getState().setIpInfo(value);
if(iosRecovery){
 fixture.setError=code=>{errorCode=code;return useAppStore.getState().refreshProxyStatus();};
 api.proxy.removeIosVpnProfile=async()=>{await runProxyAction('remove');errorCode=undefined;};
}
setToastImpl({success:text=>fixture.messages.push(['success',text]),info:text=>fixture.messages.push(['info',text]),warning:text=>fixture.messages.push(['warning',text]),error:text=>fixture.messages.push(['error',text])});
useStagedConfigStore.setState({enabled:false,hydrated:true,entries:[]});
useAppStore.setState({config:structuredClone(disk),servers,selectedServerId:selected,proxyStatus:iosObservation?null:{running:false,errorCode},privacyMode:false,invalidNodes:[]});
if(iosObservation) useAppStore.setState({privacyMode:false,ipInfo:{direct:{ip:'198.51.100.33',countryCode:'US'}}});
const root=createRoot(document.getElementById('root'));
fixture.showScreen=(screen)=>root.render(<main className="mobile-root">{screen==='nodes'?<MobileNodesScreen/>:<MobileHomeScreen/>}{<MobileFormHost/>}</main>);
if(params.has('trafficChart')){
 fixture.setGeneration=(generation)=>{proxyRunning=true;mainGeneration=generation;return useAppStore.getState().refreshProxyStatus();};
 api.stats.subscribe=async topic=>{if(topic==='stats') fixture.statsWanted=true;};
 api.stats.unsubscribe=async topic=>{if(topic==='stats') fixture.statsWanted=false;};
 api.stats.onStatsUpdated=cb=>{
  fixture.frame=(monotonicMs,total,generation,reprime=false)=>cb({
   totalDownload:total,totalUpload:total,trafficSample:{monotonicMs,generation,reprime},
  });
  return ()=>{fixture.frame=null;};
 };
 await fixture.setGeneration(1);
 root.render(<MobileApp/>);
}else if(params.has('homePower')) {
 const native = params.has('nativeNav');
 document.documentElement.dataset.mobileOs = native ? 'ios' : 'android';
 if (native) {
  window.__polarisIosViewport = { sequence: 1, documentId: crypto.randomUUID(), value: {
   width: 390, height: 844, isPad: false, reservedRegions: [],
  } };
  api.app.setTabNavigation = async snapshot => {
   fixture.native = snapshot;
   return { managed: true };
  };
  fixture.nativeSelect = id => window.dispatchEvent(new CustomEvent('polaris:ios-tab-navigation-intent', { detail: { id } }));
 }
 fixture.stage=()=>fixture.draft({mode:'manual'});
 fixture.unstage=()=>useStagedConfigStore.setState({ entries: [] });
 root.render(<MobileApp/>);
}else fixture.showScreen(params.get('screen'));
`;

type Route = 'home-node' | 'home-direct' | 'home-block' | 'nodes-node';
const routes: Route[] = ['home-node', 'home-direct', 'home-block', 'nodes-node'];
const selectedFor = (route: Route) => route === 'home-direct' ? '__direct__' : route === 'home-block' ? '__block__' : 'node-a';
let browser: Browser;
let origin: string;

async function openHomePicker(page: Page, route: Route) {
  await page.locator('[data-write-control="switch-node"]').first().click();
  const picker = page.locator('.h-picker-sheet');
  await picker.waitFor();
  if (route === 'home-node') {
    const manualGroup = picker.locator('[data-group-id="manual"]');
    await manualGroup.waitFor();
    if (await manualGroup.getAttribute('aria-expanded') === 'false') await manualGroup.click();
  }
}

async function open(route: Route, intent = 'auto', selected = selectedFor(route)): Promise<Page> {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  page.setDefaultTimeout(7_000);
  await page.goto(`${origin}/__manual?screen=${route.startsWith('nodes') ? 'nodes' : 'home'}&intent=${intent}&selected=${selected}`);
  await page.locator(route.startsWith('nodes') ? '[data-exit-write="node-use"]' : '[data-write-control="switch-node"]').first().waitFor();
  // Let the existing home settings hook finish its mount read before tracing writes.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await page.evaluate(() => (window as any).__manual.begin());
  if (route.startsWith('home')) await openHomePicker(page, route);
  return page;
}

function target(page: Page, route: Route, node = 'a') {
  if (route === 'home-direct' || route === 'home-block') return page.locator(`[data-exit-write="home-sentinel-${route.slice(5)}"]`);
  if (route === 'nodes-node') return page.locator('[data-exit-write="node-use"]').filter({ hasText: `Fixture ${node}` });
  return page.locator(`[data-picker-node="node-${node}"] button`);
}

const snapshot = (page: Page) => page.evaluate(() => {
  const fixture = (window as any).__manual;
  return { ...fixture.state(), trace: fixture.trace, disk: fixture.disk(), messages: fixture.messages };
});
const settled = (page: Page, route: Route) => route.startsWith('home')
  ? page.locator('.h-picker-sheet').waitFor({ state: 'detached' })
  : page.waitForFunction(() => !(window as any).__manual.state().config.selectionIntent);

// Opt-in matches the repository browser suites; one Chromium process, sequential cases.
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile explicit manual selection leaves Auto', () => {
  setupViteBrowser('polaris-manual-selection-', root, {
    name: 'manual-selection-fixture',
    resolveId(id) { if (id === '/manual-selection-fixture.tsx') return id; },
    load(id) { if (id === '/manual-selection-fixture.tsx') return entry; },
    configureServer(vite) { vite.middlewares.use('/__manual', async (_req, res) => {
      res.setHeader('Content-Type', 'text/html');
      res.end(await vite.transformIndexHtml('/__manual', '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/manual-selection-fixture.tsx"></script></html>'));
    }); },
  }, (readyBrowser, readyOrigin) => {
    browser = readyBrowser;
    origin = readyOrigin;
  });

  it('restores only fresh same-core traffic history when returning to Home', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(`${origin}/__manual?trafficChart`);
      const demand = (wanted: boolean) => page.waitForFunction((value) => {
        const { frame, statsWanted } = (window as any).__manual;
        return Boolean(frame) === value && statsWanted === value;
      }, wanted);
      const frame = (...args: [number, number, number, boolean?]) => page.evaluate(async (values) => {
        (window as any).__manual.frame(...values);
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      }, args);
      const chart = page.locator('.h-series.dn');
      const navigation = page.getByRole('navigation', { name: '主要导航' });
      const connections = navigation.getByRole('button', { name: '连接', exact: true });
      const home = navigation.getByRole('button', { name: '首页，已连接', exact: true });
      await demand(true);
      await frame(1000, 0, 1);
      await frame(2000, 100, 1);
      await frame(3000, 200, 1);
      const originalPath = await chart.getAttribute('d');
      expect(originalPath).toMatch(/^M /);

      await connections.click();
      await demand(false);
      await home.click();
      await demand(true);
      await frame(3000, 200, 1, true); // Retried delivery of the last frame cannot restore the chart.
      expect(await chart.count()).toBe(0);
      await frame(4000, 1000, 1);
      expect(await chart.getAttribute('d')).toBe(originalPath);
      await frame(5000, 1100, 1);
      await frame(6000, 1200, 1);
      expect((await chart.getAttribute('d'))?.match(/M /g)).toHaveLength(2);

      await connections.click();
      await demand(false);
      await page.evaluate(() => (window as any).__manual.setGeneration(2));
      await home.click();
      await demand(true);
      await frame(7000, 1300, 1); // Ignore a late frame from the previous generation.
      expect(await chart.count()).toBe(0);
      await frame(8000, 0, 2);
      expect(await chart.count()).toBe(0);
    } finally {
      await page.close();
    }
  });

  it('reports iOS VPN removal refusals and clears only the settled warning after success', async () => {
    const page = await browser.newPage();
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual&iosRecovery`);
      const connect = page.locator('[data-write-control="connect"]');
      const remove = page.getByRole('button', { name: '移除 VPN 配置', exact: true });
      const confirmRemoval = async () => {
        await remove.click();
        await page.getByRole('dialog', { name: '移除 VPN 配置' }).getByRole('button', { name: '删除' }).click();
        await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'remove');
      };
      await confirmRemoval();
      await page.evaluate(() => (window as any).__manual.releaseProxyAction({ code: 'IOS_PREVIOUS_OPERATION_UNCONFIRMED' }));
      await page.locator('[data-write-error="remove-ios-vpn-profile"]').filter({ hasText: '上一次 VPN 操作仍待确认' }).waitFor();
      expect(await page.locator('[data-write-error="connect"]').textContent()).toContain('上一次 VPN 操作未能确认完成');
      await confirmRemoval();
      await page.evaluate(() => {
        const fixture = (window as any).__manual;
        fixture.failStatus = true;
        fixture.releaseProxyAction();
      });
      await remove.waitFor({ state: 'detached' });
      expect(await connect.getAttribute('aria-label')).toBe('连接');
      expect((await snapshot(page)).messages).toEqual([['success', 'VPN 配置已移除']]);
      await page.evaluate(() => {
        const fixture = (window as any).__manual;
        fixture.failStatus = false;
        return fixture.setError('IOS_PREVIOUS_OPERATION_UNCONFIRMED');
      });
      await remove.waitFor();
    } finally { await page.close(); }
  }, 10_000);

  it('keeps ordinary retry after iOS legacy recovery is refused, including after Home remounts', async () => {
    const page = await browser.newPage();
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual&iosRecovery`);
      const connect = page.locator('[data-write-control="connect"]');
      const remove = page.getByRole('button', { name: '移除 VPN 配置', exact: true });
      const warning = page.locator('[data-write-error="connect"]').filter({ hasText: '可在「连接」的「日志」中' });
      await remove.waitFor();
      expect(await connect.getAttribute('aria-label')).toBe('恢复连接');
      await connect.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'start');
      await page.evaluate(() => (window as any).__manual.releaseProxyAction({ code: 'IOS_RETIREMENT_UNKNOWN' }));
      await warning.waitFor();
      await remove.waitFor({ state: 'detached' });
      expect(await connect.getAttribute('aria-label')).toBe('连接');

      // Neither a clean-looking snapshot nor a Home remount settles the refusal.
      await page.evaluate(async () => {
        const fixture = (window as any).__manual;
        await fixture.setError(undefined);
        fixture.showScreen('nodes');
      });
      await connect.waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__manual.showScreen('home'));
      await warning.waitFor();
      await page.evaluate(() => (window as any).__manual.setError('IOS_PREVIOUS_OPERATION_UNCONFIRMED'));
      expect(await remove.count()).toBe(0);
      expect(await connect.getAttribute('aria-label')).toBe('连接');
      await connect.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'start');
      await page.evaluate(() => (window as any).__manual.releaseProxyAction({ code: 'IOS_PREVIOUS_OPERATION_UNCONFIRMED' }));
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === null);
      await warning.waitFor();
      expect(await page.evaluate(() => (window as any).__manual.legacyStarts)).toEqual([true, false]);
      expect(await remove.count()).toBe(0);

      // An attested system session can still be stopped. It clears the previous refusal.
      await page.evaluate(() => (window as any).__manual.setIosStatus('ready'));
      await page.getByRole('button', { name: '断开', exact: true }).waitFor();
      await warning.waitFor({ state: 'detached' });
      await connect.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'stop');
      await page.evaluate(async () => {
        const fixture = (window as any).__manual;
        await fixture.setError(undefined);
        fixture.releaseProxyAction();
      });
      await page.getByRole('button', { name: '连接', exact: true }).waitFor();
      await page.evaluate(() => (window as any).__manual.setError('IOS_PREVIOUS_OPERATION_UNCONFIRMED'));
      await remove.waitFor();
      expect(await connect.getAttribute('aria-label')).toBe('恢复连接');
    } finally { await page.close(); }
  }, 10_000);

  it('only refreshes a failed iOS Stop until status allows the normal Start action', async () => {
    const page = await browser.newPage();
    const pageErrors: Error[] = [];
    page.on('pageerror', error => pageErrors.push(error));
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual&iosRecovery`);
      const connect = page.locator('[data-write-control="connect"]');
      await connect.and(page.getByRole('button',{ name: '恢复连接', exact: true })).waitFor();
      await page.evaluate(() => (window as any).__manual.setError('IOS_STOP_CLEANUP_FAILED'));
      await page.locator('[data-write-error="connect"]').filter({ hasText: '系统 VPN 已断开' }).waitFor();
      await connect.and(page.getByRole('button', { name: '刷新', exact: true })).waitFor();
      expect(await page.getByRole('button', { name: '移除 VPN 配置', exact: true }).count()).toBe(0);

      const readCount = await page.evaluate(() => (window as any).__manual.statusReads);
      const refresh = page.getByRole('button', { name: '刷新', exact: true });
      await refresh.click();
      await page.waitForFunction(count => (window as any).__manual.statusReads === count + 1, readCount);
      expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual([]);

      await page.evaluate(() => { (window as any).__manual.failStatus = true; });
      await refresh.click();
      await page.waitForFunction(count => (window as any).__manual.statusReads === count + 2, readCount);
      await page.getByRole('button', { name: '刷新', exact: true }).and(page.locator(':enabled')).waitFor();
      expect(pageErrors).toEqual([]);
      expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual([]);
      await page.evaluate(() => { (window as any).__manual.failStatus = false; });
      await page.evaluate(() => (window as any).__manual.setError('IOS_PREVIOUS_OPERATION_UNCONFIRMED'));
      await connect.and(page.getByRole('button',{ name: '恢复连接', exact: true })).waitFor();

      await page.evaluate(() => (window as any).__manual.setError(undefined));
      await page.getByRole('button', { name: '连接', exact: true }).click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'start');
      expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual(['start']);
      expect(await page.evaluate(() => (window as any).__manual.legacyStarts)).toEqual([false]);
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await page.getByRole('button', { name: '断开', exact: true }).waitFor();
    } finally { await page.close(); }
  }, 10_000);

  it('shows iOS observation progress, a failure reason, and the exact Stop action once ready', async () => {
    const page = await browser.newPage();
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual&iosObservation`);
      const connect = page.locator('[data-write-control="connect"]');
      await page.locator('.h-runchip.s-checking').waitFor();
      expect(await connect.isDisabled()).toBe(true);

      const nativeError = 'VPN profile observation timed out';
      await page.evaluate(error => (window as any).__manual.setIosStatus('unavailable', error), nativeError);
      const warning = page.locator('[data-write-error="connect"]');
      await warning.filter({ hasText: '上一次 VPN 操作未能确认完成。' }).waitFor();
      expect(await warning.textContent()).not.toContain(nativeError);
      expect(await connect.isDisabled()).toBe(true);

      await page.evaluate(() => (window as any).__manual.setIosStatus('ready'));
      await page.locator('.h-runchip.s-running').filter({ hasText: /^\s*已连接\s*$/ }).waitFor();
      expect(await page.getByText('出口未确认', { exact: true }).count()).toBe(1);
      const exit = page.locator('.h-exit-info');
      expect(await exit.innerText()).not.toContain('198.51.100.33');
      expect(await exit.locator('.h-exit-direct, .h-exit-flag').count()).toBe(0);
      expect(await connect.getAttribute('aria-label')).toBe('断开');
      await connect.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'stop');
      expect(await connect.isDisabled()).toBe(true);
      expect(await connect.getAttribute('aria-label')).toBe('断开');
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await page.locator('.h-runchip.s-stopped').waitFor();
      expect(await exit.innerText()).toContain('198.51.100.33');
      expect(await exit.locator('.h-exit-direct').count()).toBe(1);
      expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual(['stop']);
    } finally { await page.close(); }
  });

  it('keeps cold iOS connection information stable until the live tunnel and its data arrive', async () => {
    const page = await browser.newPage({ viewport: { width: 820, height: 844 } });
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual&iosObservation`);
      const title = page.locator('.h-nodename');
      const status = page.locator('.h-runchip');
      const exit = page.locator('.h-exit-address');
      const chart = page.locator('[data-home-card="traffic-chart"]');
      const outbounds = page.locator('[data-home-card="traffic-composition"]');
      const power = page.locator('[data-write-control="connect"]');
      await page.locator('.h-flow[data-home-split]').waitFor();
      const initialChart = await chart.elementHandle();
      await status.and(page.locator('.s-checking')).waitFor();
      const initial = { title: await title.textContent(), exit: await exit.textContent(), empty: await outbounds.locator('.h-empty').textContent() };
      expect(await power.isDisabled()).toBe(true);

      // The relay can send its unscoped empty baseline before it can read the provider.
      await page.evaluate(() => {
        const f = (window as any).__manual;
        f.detail?.({ generation: 1, reset: true, sequence: 1, connections: [], at: 100 });
        return f.setIosStatus('ready');
      });
      await status.and(page.locator('.s-running')).waitFor();
      expect(await title.textContent()).toBe('出口未确认');
      expect(await power.getAttribute('aria-label')).toBe('断开');
      expect(await exit.textContent()).toBe(initial.exit);
      expect(await outbounds.locator('.h-empty').textContent()).toBe(initial.empty);
      expect(await initialChart?.evaluate(node => node.isConnected)).toBe(true);

      await page.evaluate(() => (window as any).__manual.setIosStatus('ready', undefined, 'node-b'));
      await title.filter({ hasText: 'Fixture b' }).waitFor();
      await page.waitForFunction(() => !!(window as any).__manual.detail);
      await page.evaluate(() => {
        const f = (window as any).__manual;
        f.ipInfo({ revision: 1, iosMeasurementEpoch: 'fixture-stop', proxy: null, direct: null, loading: true, updatedAt: 0 });
        f.detail({ generation: 2, reset: false, sequence: 1, snapshotTooLarge: true, iosMeasurementEpoch: 'fixture-stop', connections: [], at: 150 });
      });
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      for (const id of ['traffic-composition', 'rule-hits', 'host-traffic-top']) {
        expect(await page.locator(`[data-home-card="${id}"] .h-empty`).textContent()).toBe('连接数据过大，暂时无法显示完整列表。');
      }
      expect(await exit.textContent()).toBe(initial.exit);
      await page.evaluate(() => {
        const f = (window as any).__manual;
        f.ipInfo({ revision: 2, iosMeasurementEpoch: 'fixture-stop', proxy: { ip: '198.51.100.9' }, direct: null, updatedAt: 200 });
        f.detail({ generation: 3, reset: true, sequence: 1, iosMeasurementEpoch: 'fixture-stop', connections: [], at: 200 });
      });
      await exit.filter({ hasText: '198.51.100.9' }).waitFor();
      await outbounds.getByText('暂无活动连接', { exact: true }).waitFor();

      // The same provider may move to managed custody without another VPN start.
      await page.evaluate(() => (window as any).__manual.adoptIos());
      await outbounds.getByText('正在读取连接…', { exact: true }).waitFor();
      expect(await status.getAttribute('class')).toContain('s-running');
      expect(await title.textContent()).toBe('Fixture b');
      expect(await exit.textContent()).toBe(initial.exit);
      expect(await initialChart?.evaluate(node => node.isConnected)).toBe(true);

      await power.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'stop');
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await status.and(page.locator('.s-stopped')).waitFor();
      expect(await title.textContent()).toBe('Fixture a');
      expect(await exit.textContent()).not.toContain('198.51.100.9');
      expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual(['stop']);
      expect(initial).toEqual({ title: '—', exit: '—', empty: '正在读取连接…' });
    } finally { await page.close(); }
  });

  it('keeps the confirmed iOS node title while disconnecting, then returns to the saved choice', async () => {
    const page = await browser.newPage();
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual&iosObservation`);
      const title = page.locator('.h-nodename');
      const connect = page.locator('[data-write-control="connect"]');
      await page.evaluate(() => (window as any).__manual.setIosStatus('closing'));
      await title.filter({ hasText: '出口未确认' }).waitFor();
      await page.evaluate(() => (window as any).__manual.setIosStatus('ready', undefined, 'node-b'));
      await title.filter({ hasText: 'Fixture b' }).waitFor();
      await connect.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'stop');
      // The observation can lose its confirmed exit before the closing phase.
      await page.evaluate(() => (window as any).__manual.setIosStatus('ready'));
      expect(await title.textContent()).toBe('Fixture b');
      await page.evaluate(() => (window as any).__manual.setIosStatus('closing'));
      await page.locator('.h-runchip.s-stopping').waitFor();
      expect(await title.textContent()).toBe('Fixture b');
      // No region in the name: the globe flag, never an empty slot.
      expect(await page.locator('.h-nodelead > .h-flag').evaluate(node => node.tagName)).toBe('IMG');
      expect(await page.locator('.h-nodemeta').textContent()).not.toContain('未选择节点');
      expect(await connect.isDisabled()).toBe(true);
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await page.locator('.h-runchip.s-stopped').waitFor();
      expect(await title.textContent()).toBe('Fixture a');
      await page.evaluate(() => (window as any).__manual.setIosStatus('closing'));
      await title.filter({ hasText: '出口未确认' }).waitFor();
    } finally { await page.close(); }
  });

  it('keeps the node-name flag through the iOS disconnect instead of an empty slot', async () => {
    const page = await browser.newPage();
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual&iosObservation&names=HK`);
      const title = page.locator('.h-nodename');
      const flag = page.locator('.h-nodelead > .h-flag');
      await page.evaluate(() => (window as any).__manual.setIosStatus('ready', undefined, 'node-b'));
      await title.filter({ hasText: 'HK b' }).waitFor();
      const nameFlag = await flag.getAttribute('src');
      expect(nameFlag).toMatch(/^data:/);
      await page.locator('[data-write-control="connect"]').click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'stop');
      await page.evaluate(() => (window as any).__manual.setIosStatus('closing'));
      await page.locator('.h-runchip.s-stopping').waitFor();
      expect(await title.textContent()).toBe('HK b');
      expect(await flag.getAttribute('src')).toBe(nameFlag);
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await page.locator('.h-runchip.s-stopped').waitFor();
      expect(await title.textContent()).toBe('HK a');
      expect(await flag.getAttribute('src')).toBe(nameFlag);
    } finally { await page.close(); }
  });

  it('keeps proxy actions busy across tabs while a start or stop awaits the bridge', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(`${origin}/__manual?screen=home&intent=manual`);
      const connect = page.locator('[data-write-control="connect"]');
      const nodeConnect = page.getByRole('dialog').getByRole('button', { name: '连接', exact: true });
      const stopFailure = 'fixture stop not confirmed';
      for (const { action, busy, settled, error } of [
        { action: 'start', busy: 'starting', settled: 'running' },
        { action: 'stop', busy: 'stopping', settled: 'running', error: stopFailure },
        { action: 'stop', busy: 'stopping', settled: 'stopped' },
      ]) {
        await connect.click();
        await page.waitForFunction(action => (window as any).__manual.pendingProxyAction === action, action);
        if (action === 'stop') expect(await page.getByRole('dialog').count()).toBe(0);
        await page.locator(`.h-runchip.s-${busy}`).waitFor();

        await page.evaluate(() => (window as any).__manual.showScreen('nodes'));
        await connect.waitFor({ state: 'detached' });
        await page.locator('.mn-row-more').first().click();
        if (action === 'start') {
          expect(await nodeConnect.getAttribute('data-disabled-reason')).toBe('');
          await nodeConnect.click();
          expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual(['start']);
        } else {
          expect(await nodeConnect.count()).toBe(0);
        }
        await page.evaluate(() => (window as any).__manual.showScreen('home'));
        await connect.waitFor();
        expect(await page.locator(`.h-runchip.s-${busy}`).count()).toBe(1);
        expect(await connect.isDisabled()).toBe(true);

        await page.evaluate(error => (window as any).__manual.releaseProxyAction(error), error);
        await page.locator(`.h-runchip.s-${settled}`).waitFor();
        expect(await connect.isEnabled()).toBe(true);
      }
      await page.evaluate(() => (window as any).__manual.showScreen('nodes'));
      await page.locator('.mn-row-more').first().click();
      expect(await nodeConnect.isEnabled()).toBe(true);
      const actions = await page.evaluate(() => (window as any).__manual.proxyActions);
      expect(actions).toEqual(['start', 'stop', 'stop']);
      const messages = await page.evaluate(() => (window as any).__manual.messages);
      expect(messages).toEqual([['error', '操作失败']]);
    } finally { await page.close(); }
  });

  it.each([[390, 844], [844, 390]])('keeps power in Home and marks an active connection at %d × %d', async (width, height) => {
    const page = await browser.newPage({ viewport: { width, height } });
    page.setDefaultTimeout(5000);
    try {
      await page.goto(`${origin}/__manual?homePower&intent=manual`);
      const card = page.locator('[data-home-card="node-status-card"]');
      const power = card.locator('[data-write-control="connect"]');
      const nav = page.locator('.m-nav');
      const mark = nav.locator('.m-nav-indicator[data-state="connected"]');
      await power.waitFor();
      expect(await page.locator('.h-header, .h-brandline').count()).toBe(0);
      expect(await nav.locator('.m-nav-item').count()).toBe(5);
      await page.evaluate(() => (window as any).__manual.stage());
      await power.click();
      const reason = page.getByRole('dialog');
      await reason.getByText('请先保存配置', { exact: false }).waitFor();
      expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual([]);
      await reason.getByRole('button', { name: '关闭', exact: true }).click();
      await page.evaluate(() => (window as any).__manual.unstage());
      await power.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'start');
      expect(await mark.count()).toBe(0);
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await mark.waitFor();
      expect(await mark.locator('..').locator('..').getAttribute('aria-current')).toBe('page');
      const nodes = nav.getByRole('button', { name: '节点', exact: true });
      await nodes.click();
      await power.waitFor({ state: 'detached' });
      await mark.waitFor();
      expect(await nodes.getAttribute('aria-current')).toBe('page');
      await nav.getByRole('button', { name: '首页，已连接', exact: true }).click();
      await power.click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'stop');
      expect(await page.getByRole('dialog').count()).toBe(0);
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await mark.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__manual.proxyActions)).toEqual(['start', 'stop']);
    } finally { await page.close(); }
  }, 20_000);

  it('updates the native Home image state without changing selection or adding an action item', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5000);
    const snapshotMatches = (expected: { page: string; indicator?: string }) => page.waitForFunction(expected => {
      const current = (window as any).__manual.native;
      return current?.visible && current.selected === expected.page && current.items.length === 5 &&
        current.items.find((item: any) => item.id === 'home')?.indicator === expected.indicator;
    }, expected);
    try {
      await page.goto(`${origin}/__manual?homePower&nativeNav&intent=manual`);
      await snapshotMatches({ page: 'home' });
      expect(await page.locator('.m-nav').count()).toBe(0);
      await page.locator('[data-write-control="connect"]').click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'start');
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await snapshotMatches({ page: 'home', indicator: 'connected' });
      await page.evaluate(() => (window as any).__manual.nativeSelect('nodes'));
      await snapshotMatches({ page: 'nodes', indicator: 'connected' });
      expect(await page.locator('[data-write-control="connect"]').count()).toBe(0);
      await page.evaluate(() => (window as any).__manual.nativeSelect('home'));
      await page.locator('[data-write-control="connect"]').click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'stop');
      expect(await page.getByRole('dialog').count()).toBe(0);
      await page.evaluate(() => (window as any).__manual.releaseProxyAction());
      await snapshotMatches({ page: 'home' });
    } finally { await page.close(); }
  }, 20_000);

  it('keeps a node-row start rejection localized without showing raw IPC details', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(`${origin}/__manual?screen=nodes&intent=manual`);
      await page.locator('.mn-row-more').first().click();
      await page.getByRole('dialog').getByRole('button', { name: '连接', exact: true }).click();
      await page.waitForFunction(() => (window as any).__manual.pendingProxyAction === 'start');
      await page.evaluate(() => (window as any).__manual.releaseProxyAction('raw fixture path'));
      const warning = page.locator('.mn-notice.err');
      await warning.filter({ hasText: '操作失败' }).waitFor();
      expect(await warning.textContent()).not.toContain('raw fixture path');
    } finally { await page.close(); }
  });

  it('shows a rejected home selection without a stale pending toast after delayed readback', async () => {
    const page = await open('home-node', 'manual', 'node-b');
    try {
      await page.evaluate(() => {
        const fixture = (window as any).__manual;
        fixture.switchStatus = 'pending';
        fixture.switchIntent = 27;
        fixture.holdRead = true;
      });
      await target(page, 'home-node').click();
      await expect.poll(async () => (await snapshot(page)).trace).toEqual([['switch', 'node-a'], ['get']]);
      await page.evaluate(() => {
        const fixture = (window as any).__manual;
        fixture.emitSwitchRejection(27);
        fixture.releaseRead();
      });
      await settled(page, 'home-node');
      expect((await snapshot(page)).messages).toEqual([['error', '切换服务器时发生错误']]);
    } finally { await page.close(); }
  });

  for (const route of routes) {
    it(`${route}: unpinned Auto + same saved exit switches once and adopts the complete readback`, async () => {
      const page = await open(route);
      try {
        const button = target(page, route);
        expect(await button.isEnabled()).toBe(true);
        expect((await snapshot(page)).selected).toBe(selectedFor(route));
        expect(await button.getAttribute('aria-current')).toBeNull();
        await button.click();
        await expect.poll(async () => (await snapshot(page)).trace).toEqual([['switch', selectedFor(route)], ['get']]);
        await settled(page, route);
        const result = await snapshot(page);
        expect(result.trace).toEqual([['switch', selectedFor(route)], ['get']]);
        expect(result.config).toEqual(result.disk);
        expect(result.config.selectionIntent).toBeUndefined();
        expect(result.config.readbackMarker).toBe(1);
      } finally { await page.close(); }
    });

    it(`${route}: manual + current exit remains a no-op`, async () => {
      const page = await open(route, 'manual');
      try {
        const before = await snapshot(page);
        await target(page, route).click();
        if (route.startsWith('home')) await settled(page, route);
        // The handler is synchronous for no-op; cross a render frame before observing.
        await page.evaluate(() => new Promise(resolve => requestAnimationFrame(resolve)));
        const after = await snapshot(page);
        expect(after.trace).toEqual([]); expect(after.config).toEqual(before.config);
      } finally { await page.close(); }
    });

    it(`${route}: a different exit retains the existing switch/readback path`, async () => {
      const page = await open(route, 'manual', 'node-b');
      try {
        await target(page, route).click();
        await page.waitForFunction(id => (window as any).__manual.state().selected === id, selectedFor(route));
        const result = await snapshot(page);
        expect(result.trace).toEqual([['switch', selectedFor(route)], ['get']]);
        expect(result.config).toEqual(result.disk);
      } finally { await page.close(); }
    });

    it(`${route}: a rejected switch receipt displays one localized error`, async () => {
      const page = await open(route, 'manual', 'node-b');
      const message = '切换服务器时发生错误';
      try {
        await page.evaluate(() => { (window as any).__manual.switchStatus = 'rejected'; });
        await target(page, route).click();
        if (route.startsWith('home')) {
          await settled(page, route);
          expect((await snapshot(page)).messages).toEqual([['error', message]]);
        } else {
          const notice = page.locator('.mn-notice.err');
          await notice.waitFor();
          expect(await notice.textContent()).toContain(message);
          expect((await snapshot(page)).messages).toEqual([]);
        }
        const result = await snapshot(page);
        expect(result.trace).toEqual([['switch', selectedFor(route)], ['get']]);
        expect(result.config).toEqual(result.disk);
      } finally { await page.close(); }
    });

    for (const failure of ['command', 'readback']) {
      it(`${route}: ${failure} failure preserves intent and shows the existing error`, async () => {
        const page = await open(route);
        try {
          const before = await snapshot(page);
          await page.evaluate(failure => { const f = (window as any).__manual; f.failCommand = failure === 'command'; f.failRead = failure === 'readback'; }, failure);
          await target(page, route).click();
          await page.locator(route.startsWith('home') ? '[data-write-error="switch-node"]' : '.mn-notice.err').first().waitFor();
          if (route.startsWith('home')) await settled(page, route);
          const result = await snapshot(page);
          // A rejected switch still reads the authoritative configuration.
          expect(result.trace).toEqual([['switch', selectedFor(route)], ['get']]);
          expect(result.config).toEqual(before.config); expect(result.selected).toBe(before.selected);
          expect(result.messages).toEqual([]);
          // A command may have committed even when readback fails; UI must not infer success.
          expect(result.disk.selectionIntent === undefined).toBe(failure === 'readback');
          await page.evaluate(() => { const f = (window as any).__manual; f.failCommand = false; f.failRead = false; });
          if (route.startsWith('home')) await openHomePicker(page, route);
          await target(page, route).click(); await settled(page, route);
          const retried = await snapshot(page);
          expect(retried.config).toEqual(retried.disk);
          expect(retried.config.selectionIntent).toBeUndefined();
          expect(retried.trace.slice(-2)).toEqual([['switch', selectedFor(route)], ['get']]);
          expect(await page.locator(route.startsWith('home') ? '[data-write-error="switch-node"]' : '.mn-notice.err').count()).toBe(0);
        } finally { await page.close(); }
      });
    }

    it(`${route}: unknown intent is delegated to the backend`, async () => {
      const page = await open(route, 'unknown');
      try {
        await target(page, route).click(); await settled(page, route);
        expect((await snapshot(page)).trace).toEqual([['switch', selectedFor(route)], ['get']]);
      } finally { await page.close(); }
    });

    for (const intent of ['null', 'false', 'empty']) {
      it(`${route}: present malformed ${intent} intent is not treated as absent`, async () => {
        const page = await open(route, intent);
        try {
          await target(page, route).click(); await settled(page, route);
          expect((await snapshot(page)).trace).toEqual([['switch', selectedFor(route)], ['get']]);
        } finally { await page.close(); }
      });
    }

    it(`${route}: rapid current-exit clicks remain queued through command and readback`, async () => {
      const page = await open(route);
      try {
        const before = await snapshot(page);
        await page.evaluate(() => { const f = (window as any).__manual; f.holdCommand = true; f.holdRead = true; });
        await target(page, route).dblclick({ delay: 10 });
        await page.waitForFunction(() => (window as any).__manual.trace.length === 1);
        expect((await snapshot(page)).config).toEqual(before.config);
        await page.evaluate(() => (window as any).__manual.releaseCommand());
        await page.waitForFunction(() => (window as any).__manual.trace.length === 2);
        const duringRead = await snapshot(page);
        expect(duringRead.trace).toEqual([['switch', selectedFor(route)], ['get']]);
        expect(duringRead.config).toEqual(before.config); expect(duringRead.disk.selectionIntent).toBeUndefined();
        await page.evaluate(() => (window as any).__manual.releaseRead());
        await page.waitForFunction(() => (window as any).__manual.trace.length === 4);
        await settled(page, route);
        const result = await snapshot(page);
        expect(result.trace).toEqual([['switch', selectedFor(route)], ['get'], ['switch', selectedFor(route)], ['get']]);
        expect(result.config).toEqual(result.disk); expect(result.messages).toEqual([]);
      } finally { await page.close(); }
    });
  }

  for (const route of ['home-node', 'nodes-node'] as Route[]) {
    it(`${route}: click observes new authoritative intent without a selected-id change`, async () => {
      const page = await open(route, 'manual');
      try {
        await page.evaluate(() => { const f = (window as any).__manual; f.publish({...f.disk(),selectionIntent:{mode:'auto',scope:'subscription',subscriptionId:'sub-b'}}); });
        await target(page, route).click(); await settled(page, route);
        expect((await snapshot(page)).trace).toEqual([['switch', 'node-a'], ['get']]);
      } finally { await page.close(); }
    });

    it(`${route}: a draft that removes Auto cannot hide the disk intent`, async () => {
      const page = await open(route);
      try {
        await page.evaluate(() => (window as any).__manual.draft(undefined));
        expect(await page.evaluate(() => (window as any).__manual.effective().selectionIntent)).toBeUndefined();
        await target(page, route).click(); await settled(page, route);
        expect((await snapshot(page)).trace).toEqual([['switch', 'node-a'], ['get']]);
      } finally { await page.close(); }
    });

    it(`${route}: a draft Auto cannot turn a disk manual no-op into a write`, async () => {
      const page = await open(route, 'manual');
      try {
        await page.evaluate(() => (window as any).__manual.draft({mode:'auto',scope:'subscription',subscriptionId:'draft'}));
        expect(await page.evaluate(() => (window as any).__manual.effective().selectionIntent.subscriptionId)).toBe('draft');
        await target(page, route).click();
        if (route.startsWith('home')) await settled(page, route);
        expect((await snapshot(page)).trace).toEqual([]);
      } finally { await page.close(); }
    });

    it(`${route}: the latest disk manual state may no-op even after Auto was rendered`, async () => {
      const page = await open(route);
      try {
        await page.evaluate(() => { const f = (window as any).__manual; const config = {...f.disk()}; delete config.selectionIntent; f.publish(config); });
        await target(page, route).click();
        if (route.startsWith('home')) await settled(page, route);
        expect((await snapshot(page)).trace).toEqual([]);
      } finally { await page.close(); }
    });

    it(`${route}: missing authoritative config cannot establish a manual no-op`, async () => {
      const page = await open(route, 'manual');
      try {
        // Click in the same turn before React commits the deliberately missing config.
        await target(page, route).evaluate(button => {
          (window as any).__manual.missingConfig();
          (button as HTMLButtonElement).click();
        });
        await expect.poll(async () => (await snapshot(page)).trace).toEqual([['switch', 'node-a'], ['get']]);
      } finally { await page.close(); }
    });

    it(`${route}: different rapid targets preserve click order and final readback`, async () => {
      const page = await open(route);
      try {
        await page.evaluate(() => (window as any).__manual.holdCommand = true);
        await target(page, route, 'b').click();
        await target(page, route, 'a').click();
        expect((await snapshot(page)).trace).toEqual([['switch', 'node-b']]);
        expect((await snapshot(page)).config.selectionIntent.mode).toBe('auto');
        await page.evaluate(() => (window as any).__manual.releaseCommand());
        await expect.poll(async () => (await snapshot(page)).trace).toEqual([['switch', 'node-b'], ['get'], ['switch', 'node-a'], ['get']]);
        await settled(page, route);
        const result = await snapshot(page);
        expect(result.config).toEqual(result.disk); expect(result.selected).toBe('node-a');
      } finally { await page.close(); }
    });
  }
});
