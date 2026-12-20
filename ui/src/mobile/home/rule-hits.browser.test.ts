import path from 'node:path';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { HomeScreenView } from '/src/mobile/home/HomeScreenView';
import { filterByHostQuery, hostTopOf } from '/src/mobile/home/aggregate';
import { MobileShell } from '/src/mobile/MobileShell';
import { FormSheet } from '/src/mobile/forms/FormSheet';
import { MobileSelect } from '/src/mobile/MobileSelect';
import { dismissTop } from '/src/mobile/back-stack';
import { api } from '/src/ipc/api-client';
import i18n, { i18nReady, syncLanguageChoice } from '/src/i18n';
import zhCN from '/src/i18n/locales/zh-CN.json';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/home/home.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
await i18nReady; i18n.addResourceBundle('zh-CN','translation',zhCN,true,true); await i18n.changeLanguage('zh-CN');
const noop=()=>{};
const hits=Array.from({length:30},(_,index)=>({key:'named:规则 '+index,rule:'规则 '+index,kind:'named',policy:index%2?'direct':'proxied',count:index+1}));
hits.push({key:'policy:direct',rule:'direct',kind:'policy',policy:'direct',count:2});
const outbounds=[{key:'Proxy',bytes:50},{key:'Direct',bytes:30},{key:'Relay',bytes:15},
 {key:'Tailnet',bytes:5},{key:'Block',bytes:0}, ...Array.from({length:12},(_,i)=>({key:'Additional '+i,bytes:0}))];
const fixture=window.__ruleHits={back:dismissTop,picked:null,selectLanguage:syncLanguageChoice};
const iosActions = location.search === '?ios-actions';
if (iosActions) {
 document.documentElement.dataset.mobileOs = 'ios';
 window.__polarisIosViewport = { sequence: 1, documentId: crypto.randomUUID(), value: {
  width: 678, height: 466, isPad: false, reservedRegions: [], verticalBarSide: 'left',
  verticalBarLayout: { frame: { x: 0, y: 52, width: 80, height: 414 } },
 } };
 api.app.setTabNavigation = async ({ pageAction, card }) => {
  fixture.pageAction = pageAction;
  fixture.card = card;
  return { managed: true };
 };
}
const activeHosts=Array.from({length:55},(_,i)=>({id:String(i),rule:'final',metadata:{host:'host-'+i+'.example'},
 chains:[i===54?'late-relay':'Direct'],download:55-i}));
function App(){
 const [hostQuery,onHostQuery]=useState(''), [subject,setSubject]=useState(null), [hostsMasked,setMask]=useState(false);
 const [ruleSubjectView,setRuleSubjectView]=useState('menu');
 const [pickerOpen,setPickerOpen]=useState(false);
 const [hostLimit,setHostLimit]=useState(activeHosts.length); fixture.setHostLimit=setHostLimit; fixture.setMask=setMask;
 const [ruleHits,setHits]=useState(hits), [form,setForm]=useState(false), [composition,setComposition]=useState(outbounds);
 const [optionsDisabled,setOptionsDisabled]=useState(false); fixture.disableOptions=()=>setOptionsDisabled(true);
 const [routing,onSetRouting]=useState('smart');
 const [unlockDetailId,setUnlockDetail]=useState(null);
 fixture.setHits=setHits; fixture.setComposition=setComposition; fixture.openForm=()=>setForm(true);
 const props={t:(key,options)=>i18n.t(key,options),writeErrors:{},core:'stopped',connState:'disconnected',node:{kind:'direct'},
  onToggleConnect:noop,onNetworkCheck:noop,networkCheckBusy:false,networkCheckTip:'网络检测',tsExitWarning:'none',onTsExitAction:noop,
  pickerOpen,onOpenPicker:()=>setPickerOpen(true),onClosePicker:()=>setPickerOpen(false),pickerQuery:'',onPickerQuery:noop,
  pickRows:[],pickerSubscriptions:[],onUseAsExit:noop,onPickSentinel:noop,
  blockDisabledReason:null,routing,reverseRouting:false,onSetRouting,
  exitRegion:{kind:'unknown'},exitFlagSrc:null,exitIsDirect:true,exitProbing:false,exitIp:null,
  unlock:[{id:'netflix',name:'Netflix',badgeSrc:null,result:{status:'unlocked',region:'US'}}],
  unlockRunning:false,unlockDetailId,onOpenUnlockDetail:setUnlockDetail,onCloseUnlockDetail:()=>setUnlockDetail(null),
  samples:[],composition,ruleHits,...hostTopOf(filterByHostQuery(activeHosts.slice(0,hostLimit),hostQuery)),hostsMasked,hostQuery,onHostQuery,
  ruleSubject:subject&&{subject:{type:'domain',value:subject},coveringName:null},ruleSubjectView,
  onOpenRuleSubject:value=>{setRuleSubjectView('menu');setSubject(value);},onCloseRuleSubject:()=>setSubject(null),
  onRuleSubjectView:setRuleSubjectView,onQuickRule:noop,
  onOpenNewRule:noop,
  appendQuery:'',onAppendQuery:noop,appendTargets:[],onAppendToRule:noop,
  windowBytes:composition.reduce((sum,row)=>sum+row.bytes,0),windowConnections:ruleHits.reduce((sum,hit)=>sum+hit.count,0),kernelConnections:0,
  onOpenRuleHit:hit=>fixture.picked=hit};
 return <><MobileShell active="home" onSelect={noop} uiTheme={iosActions ? 'system' : undefined}><HomeScreenView {...props}/></MobileShell>{form&&<FormSheet compact={iosActions} title="Scroll fixture" closeLabel="Close" cancelLabel="Cancel" onRequestClose={()=>setForm(false)}>
   <MobileSelect aria-label="Scroll choices" value="0" onChange={noop}>{Array.from({length:60},(_,i)=><option key={i} value={String(i)} disabled={optionsDisabled}>Choice {i}</option>)}</MobileSelect>
   <textarea aria-label="Scroll text" style={{height:80}} defaultValue={Array.from({length:60},(_,i)=>'Line '+i).join('\\n')}/>
   {Array.from({length:60},(_,i)=><p key={i}>Field {i}</p>)}
 </FormSheet>}</>;
}
createRoot(document.getElementById('root')).render(<App/>);
`;
let browser: Browser; let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('all rule hits in real Chromium', () => {
  setupViteBrowser('polaris-rule-hits-', root, {
    name: 'rule-hits-fixture', resolveId(id) { if (id === '/rule-hits-fixture.tsx') return id; },
    load(id) { if (id === '/rule-hits-fixture.tsx') return entry; },
    configureServer(vite) { vite.middlewares.use('/__rule-hits', async (_req, res) => {
      res.setHeader('Content-Type', 'text/html');
      res.end(await vite.transformIndexHtml('/__rule-hits', '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/rule-hits-fixture.tsx"></script></html>'));
    }); },
  }, (readyBrowser, readyOrigin) => {
    browser = readyBrowser;
    origin = readyOrigin;
  });

  it('searches every active host and outbound, keeps the top 50 reachable, and returns to the chosen row', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__rule-hits');
      const card = page.locator('[data-home-card="host-traffic-top"]');
      const toggle = card.locator('.h-host-search');
      await toggle.waitFor();
      expect(await card.locator('.h-hostrow').count()).toBe(5);
      const more = card.locator('[aria-haspopup="dialog"]');
      await more.click();
      const ranking = card.getByRole('dialog', { name: '流量 TOP', exact: true });
      await ranking.waitFor();
      expect(await ranking.locator('.h-hostrow').count()).toBe(50);
      const stableHost = ranking.getByRole('button', { name: /host-3\.example/ });
      await stableHost.focus();
      await page.evaluate(() => (window as any).__ruleHits.setHostLimit(5));
      await more.waitFor({ state: 'detached' });
      expect(await stableHost.evaluate(el => el === document.activeElement)).toBe(true);
      await page.evaluate(() => (window as any).__ruleHits.setHostLimit(55));
      await more.waitFor();
      expect(await stableHost.evaluate(el => el === document.activeElement)).toBe(true);
      const host = ranking.getByRole('button', { name: /host-49\.example/ });
      await host.click();
      const subject = card.getByRole('dialog', { name: 'host-49.example', exact: true });
      await subject.waitFor();
      await page.keyboard.press('Escape');
      await ranking.waitFor();
      await page.waitForFunction(() => document.activeElement?.hasAttribute('data-host-return'));
      expect(await host.evaluate(el => el === document.activeElement)).toBe(true);
      await page.keyboard.press('Escape');
      await ranking.waitFor({ state: 'detached' });
      expect(await more.evaluate(el => el === document.activeElement)).toBe(true);
      await toggle.click();
      const query = card.getByRole('searchbox');
      await query.fill('late-relay');
      await card.getByText('host-54.example', { exact: true }).waitFor();
      await page.setViewportSize({ width: 824, height: 390 });
      expect(await query.inputValue()).toBe('late-relay');
      await query.fill('no-such-host');
      await card.getByRole('status').waitFor();
      await query.press('Escape');
      expect(await toggle.getAttribute('aria-expanded')).toBe('false');
      await page.evaluate(() => (window as any).__ruleHits.setMask(true));
      await more.click();
      await ranking.waitFor();
      expect(await ranking.locator('button.h-hostrow').count()).toBe(0);
      expect(await ranking.innerText()).not.toContain('.example');
      await page.evaluate(() => (window as any).__ruleHits.setHostLimit(0));
      await ranking.getByRole('status').waitFor();
      await page.keyboard.press('Escape');
      await page.waitForFunction(() => document.activeElement?.classList.contains('h-host-search'));
    } finally { await page.close(); }
  }, 30_000);

  it('formats outbound shares in the selected App language even under an English WebView', async () => {
    const page = await browser.newPage({ locale: 'en-US', viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__rule-hits');
      const card = page.locator('[data-home-card="traffic-composition"]');
      const trigger = card.locator('.h-outbounds-all');
      await trigger.waitFor();
      await page.evaluate(() => (window as any).__ruleHits.setComposition([
        { key: 'First', bytes: 1 }, { key: 'Remaining', bytes: 7 },
      ]));
      await trigger.click();
      const detail = page.locator('.h-outbounds-sheet');
      await detail.waitFor();
      for (const language of ['en-US', 'ru', 'fa', 'zh-TW', 'zh-CN']) {
        const expected = await page.evaluate(language => {
          (window as any).__ruleHits.selectLanguage(language);
          return new Intl.NumberFormat(language, { style: 'percent', maximumFractionDigits: 1 }).format(0.125);
        }, language);
        await page.locator(`html[lang="${language}"]`).waitFor();
        await expect.poll(() => card.locator('.h-legendshare').first().textContent(), {timeout: 1800}).toBe(expected);
        await expect.poll(() => detail.locator('.h-legendshare').first().textContent(), {timeout: 1800}).toBe(expected);
      }
      await page.keyboard.press('Escape');
      await detail.waitFor({ state: 'detached' });
      expect(await trigger.evaluate(el => el === document.activeElement)).toBe(true);
    } finally {
      await page.close();
    }
  });

  it('all rules remain reachable while the overview keeps a horizontal row of labeled charts', async () => {
    for (const [width, scale] of [[320,1],[390,1],[1040,1],[320,2]]) {
      const page = await browser.newPage({ viewport: { width, height: 844 }, hasTouch: true }); await page.goto(origin+'/__rule-hits');
      await page.locator('.h-rulehits-all').waitFor();
      await page.evaluate(scale => { document.documentElement.style.fontSize = `${16*scale}px`; }, scale);
      const track = page.locator('.h-rings');
      expect(await track.evaluate(el => getComputedStyle(el).gridAutoFlow)).toBe('column');
      const cell = track.locator('.h-ringcell').first();
      const chart = (await cell.locator('svg').boundingBox())!;
      const name = (await cell.locator('.h-ringname').boundingBox())!;
      expect(name.y).toBeGreaterThanOrEqual(chart.y + chart.height);
      expect((await cell.boundingBox())!.width).toBeGreaterThanOrEqual(44);
      await page.locator('.h-rulehits-all').click();
      const sheet = page.locator('.h-rulehits-sheet'), body = sheet.locator('.h-rulehits-body');
      await sheet.waitFor(); expect(await sheet.locator('.h-ringcell').count()).toBe(31);
      if (width !== 1040) expect(await body.evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width);
      const heading = await sheet.locator('.h-sheethead').boundingBox(), bounds = await sheet.boundingBox();
      expect(heading!.y).toBeGreaterThanOrEqual(bounds!.y);
      expect(heading!.y+heading!.height).toBeLessThanOrEqual(bounds!.y+bounds!.height);
      const triggerBounds = await page.locator('.h-rulehits-all').boundingBox(), trackBounds = await track.boundingBox();
      expect(triggerBounds!.y+triggerBounds!.height).toBeLessThanOrEqual(trackBounds!.y);
      await sheet.getByRole('button', { name: '规则 29 · 30', exact: true }).click();
      await sheet.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__ruleHits.picked)).toEqual({ key: 'named:规则 29', label: '规则 29' });
      await page.close();
    }
  }, 30_000);

  it('exposes the routing options in the floating dock without a duplicate card', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true });
    try {
      await page.goto(origin + '/__rule-hits');
      const trigger = page.getByRole('button', { name: '分流策略', exact: true });
      await trigger.waitFor();
      expect(await page.locator('[data-home-card="mode-chips"]').count()).toBe(0);
      const group = page.getByRole('group', { name: '分流策略' });
      for (const [previous, next] of [['智能', '全局'], ['全局', '直连'], ['直连', '智能']]) {
        if (!(await group.isVisible())) await trigger.tap();
        await group.waitFor();
        expect(await group.getByRole('button').allTextContents()).toEqual(['智能', '全局', '直连']);
        expect(await group.getByRole('button', { name: previous, exact: true }).getAttribute('aria-pressed')).toBe('true');
        await group.getByRole('button', { name: next, exact: true }).tap();
      }
      if (!(await group.isVisible())) await trigger.tap();
      await group.waitFor();
      expect(await group.getByRole('button', { name: '智能', exact: true }).getAttribute('aria-pressed')).toBe('true');
    } finally {
      await page.close();
    }
  });

  it('keeps only complete rule-hit tiles as the content width changes', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true });
    try {
      await page.goto(origin + '/__rule-hits');
      const track = page.locator('.h-rings');
      await track.waitFor();
      for (const [width, height, fontSize] of [[390, 844, 16], [320, 640, 32], [667, 390, 16], [844, 390, 16]]) {
        await page.setViewportSize({ width, height });
        await track.evaluate((el, size) => { el.ownerDocument.documentElement.style.fontSize = `${size}px`; }, fontSize);
        await expect.poll(() => track.evaluate((el, min) => {
          const rect = el.getBoundingClientRect();
          const gap = parseFloat(getComputedStyle(el).columnGap);
          const fits = Math.min(4, Math.max(1, Math.floor((el.clientWidth + gap) / (min + gap))));
          const tiles = Array.from(el.children, tile => tile.getBoundingClientRect());
          return tiles.length === fits && tiles.every(tile =>
            tile.x >= rect.x - 0.5 && tile.right <= rect.right + 0.5 && tile.y === tiles[0]?.y);
        }, 4 * fontSize)).toBe(true);
      }
      await track.getByRole('button', { name: '规则 0 · 1', exact: true }).click();
      expect(await page.evaluate(() => (window as any).__ruleHits.picked)).toEqual({ key: 'named:规则 0', label: '规则 0' });
    } finally {
      await page.close();
    }
  });

  it('hidden scrollbar chrome leaves page, vertical tracks, body portals and textarea scrolling intact', async () => {
    const page=await browser.newPage({viewport:{width:390,height:844}}); await page.goto(origin+'/__rule-hits');
    const track=page.locator('.h-rings'), scroller=page.locator('.m-scroll'); await track.waitFor();
    const hidden=async(selector:string)=>{
      expect(await page.locator(selector).evaluate(el=>getComputedStyle(el).scrollbarWidth)).toBe('none');
      expect(await page.locator(selector).evaluate(el=>getComputedStyle(el,'::-webkit-scrollbar').display)).toBe('none');
    };
    await hidden('.m-scroll'); await hidden('.h-rings');
    await scroller.hover({position:{x:5,y:15}}); await page.mouse.wheel(0,300);
    await page.waitForFunction(()=>document.querySelector('.m-scroll')!.scrollTop>0);
    expect(await track.evaluate(el => el.scrollWidth)).toBe(await track.evaluate(el => el.clientWidth));
    await page.locator('.h-rulehits-all').click(); await hidden('.h-rulehits-body');
    const body=page.locator('.h-rulehits-body'); await body.hover(); await page.mouse.wheel(0,10000);
    await page.waitForFunction(()=>{const el=document.querySelector('.h-rulehits-body')!;return el.scrollTop+el.clientHeight>=el.scrollHeight-1;});
    expect(await page.locator('.h-rulehits-sheet .m-sheet-close').isVisible()).toBe(true);
    await page.keyboard.press('Escape');
    await page.evaluate(()=>(window as any).__ruleHits.openForm()); await page.locator('.m-form-body').waitFor();
    await hidden('.m-form-body'); await hidden('textarea');
    await page.locator('textarea').focus(); await page.keyboard.press('Control+End');
    expect(await page.locator('textarea').evaluate(el=>el.scrollTop)).toBeGreaterThan(0);
    await page.locator('.m-form-body').hover(); await page.mouse.wheel(0,350);
    await page.waitForFunction(()=>document.querySelector('.m-form-body')!.scrollTop>0);
    await page.getByRole('combobox',{name:'Scroll choices'}).click(); await page.locator('.m-select-panel').waitFor(); await hidden('.m-select-panel');
    await page.getByRole('option',{name:'Choice 59',exact:true}).focus();
    expect(await page.locator('.m-select-panel').evaluate(el=>el.scrollTop)).toBeGreaterThan(0);
    expect(await page.locator('.m-select-panel').evaluate(panel => {
      const bounds = panel.getBoundingClientRect();
      const topInset = document.elementFromPoint(bounds.x + bounds.width / 2, bounds.top + 6);
      return panel.querySelector('.m-select-head')!.contains(topInset);
    })).toBe(true);
    await page.keyboard.press('Escape'); expect(await page.locator('.m-form-panel').count()).toBe(1);
    await page.close();
  },30_000);

  it('keeps all observed outbounds in the ring and their exact shares in the scrollable sheet', async () => {
    const page = await browser.newPage({ viewport: { width: 320, height: 420 } }); await page.goto(origin+'/__rule-hits');
    const card = page.locator('[data-home-card="traffic-composition"]'), trigger = card.locator('.h-outbounds-all');
    const sheet = page.locator('.h-outbounds-sheet'), body = sheet.locator('.h-outbounds-body');
    await trigger.waitFor();
    expect(await card.locator('.h-legend li').count()).toBe(3);
    expect(await card.locator('.h-outbound-segment').count()).toBe(4);
    await trigger.click(); await sheet.waitFor();
    expect(await body.locator('li').count()).toBe(17);
    for (const [tag, share] of [['Proxy', '50%'], ['Direct', '30%'], ['Tailnet', '5%'], ['Block', '0%']]) {
      const row = body.locator('li').filter({ has: page.getByText(tag, { exact: true }) });
      expect(await row.locator('.h-legendval').innerText()).toBe(share);
    }
    await body.focus(); await page.keyboard.press('End');
    await page.waitForFunction(()=>document.querySelector('.h-outbounds-body')!.scrollTop>0);
    await page.keyboard.press('Escape'); await sheet.waitFor({state:'detached'});
    expect(await trigger.evaluate(el => el === document.activeElement)).toBe(true);
    await page.evaluate(()=>(window as any).__ruleHits.setComposition([]));
    await card.getByText('暂无活动连接').waitFor();
    expect(await trigger.count()).toBe(0);
    await page.close();
  },30_000);

  it('opens the routing strategy as a floating panel from the UIKit button', async () => {
    const page = await browser.newPage({ viewport: { width: 678, height: 466 } });
    try {
      await page.goto(origin + '/__rule-hits?ios-actions');
      const id = await page.waitForFunction(() => {
        const action = (window as any).__ruleHits.pageAction;
        return action?.items[0]?.kind === 'routing' && action.id;
      }).then(handle => handle.jsonValue() as Promise<string>);
      const inline = page.locator('[data-home-card="mode-chips"] .h-routing');
      const panel = page.locator('.m-native-commands-panel');
      expect(await inline.isVisible()).toBe(true);
      await page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      await inline.waitFor({ state: 'hidden' });
      expect(await panel.isVisible()).toBe(false);
      await page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'routing', {x: -55, y: 101, width: 38, height: 38}), id);
      const choice = panel.locator('.h-route-option').nth(1);
      await choice.waitFor();
      expect(await page.getByRole('dialog').count()).toBe(0);
      await expect.poll(async () => (await panel.boundingBox())!.width).toBeLessThanOrEqual(152);
      await choice.click();
      await panel.waitFor({ state: 'hidden' });
      expect(await choice.getAttribute('aria-pressed')).toBe('true');
    } finally { await page.close(); }
  });

  it('frosts both edges beside a side bar without covering the first card', async () => {
    const page = await browser.newPage({ viewport: { width: 377, height: 678 } });
    try {
      await page.goto(origin + '/__rule-hits?ios-actions');
      await page.evaluate(() => {
        const frame = window.__polarisIosViewport!;
        window.__polarisIosViewport = { ...frame, sequence: frame.sequence + 1,
          value: { ...frame.value, width: 377, height: 678, verticalBarSide: 'right' } };
        document.documentElement.dataset.iosVerticalBarSide = 'right';
        document.documentElement.style.setProperty('--safe-b', '34px');
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      });
      const scroll = page.locator('.m-scroll');
      const bands = () => scroll.evaluate(el => ['::before', '::after'].map(edge => {
        const { position, display, height, transform } = getComputedStyle(el, edge);
        const offset = transform === 'none' ? 0 : new DOMMatrixReadOnly(transform).m42;
        return { position, display, height: parseFloat(height) + offset };
      }));
      const [top, bottom] = await bands();
      expect([top, bottom]).toMatchObject([{ position: 'sticky', display: 'block' }, { position: 'sticky', display: 'block' }]);
      const firstCard = await page.locator('.m-page').evaluate(el => parseFloat(getComputedStyle(el).paddingTop));
      expect(top!.height).toBeLessThanOrEqual(firstCard);
      expect(bottom!.height).toBe(46);
      expect(await page.locator('.m-page').evaluate(el => getComputedStyle(el).paddingBottom)).toBe('34px');
      await scroll.evaluate(el => el.scrollTo({ top: 200, behavior: 'instant' }));
      await expect.poll(async () => (await bands())[0]!.height).toBeGreaterThan(top!.height);
      expect((await bands())[1]).toEqual(bottom);
    } finally { await page.close(); }
  });

  it('presents the host rule menu as one native card and returns through its actual parent', async () => {
    const page = await browser.newPage({ viewport: { width: 382, height: 678 } });
    try {
      await page.addInitScript(() => { window.__polarisIosPresentsCards = true; });
      await page.goto(origin + '/__rule-hits?ios-actions');
      const hosts = page.locator('[data-home-card="host-traffic-top"]');
      const card = () => page.evaluate(() => (window as any).__ruleHits.card);
      const layout = () => page.evaluate(() => window.__polarisIosCard!.layout({ width: 374, height: 488, bottom: 34 }));
      const dismiss = () => page.evaluate(() => window.__polarisIosCard!.perform({ kind: 'close' }));
      await hosts.getByRole('button', { name: /host-0\.example/ }).click();
      await expect.poll(card).toMatchObject({ title: 'host-0.example', close: { label: '关闭' } });
      await layout();
      expect(await page.getByRole('dialog').evaluate(el => getComputedStyle(el).opacity)).toBe('1');
      expect(await page.getByRole('dialog').locator('.h-sheethead').isVisible()).toBe(false);
      await page.getByRole('button', { name: '加入已有规则…' }).click();
      await expect.poll(card).toMatchObject({ title: '加入已有规则', back: true, close: { label: '返回' } });
      await dismiss();
      await expect.poll(card).toMatchObject({ title: 'host-0.example', close: { label: '关闭' } });
      await dismiss();
      await expect.poll(card).toBeFalsy();
      await page.evaluate(() => window.__polarisIosCard!.settle());
      await hosts.locator('[aria-haspopup="dialog"]').click();
      await expect.poll(card).toMatchObject({ title: '流量 TOP' });
      await layout();
      await page.getByRole('dialog').getByRole('button', { name: /host-1\.example/ }).click();
      await expect.poll(card).toMatchObject({ title: 'host-1.example', back: true });
      await dismiss();
      await expect.poll(card).toMatchObject({ title: '流量 TOP' });
    } finally { await page.close(); }
  }, 30_000);

  it('keeps Home sheet Close in the heading and hands nested Back to UIKit', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 678, height: 466 } });
    try {
      await page.goto(origin + '/__rule-hits?ios-actions');
      const request = (after = '', label?: string, kind: 'back' = 'back') => page.waitForFunction(({ after, label, kind }) => {
        const action = (window as any).__ruleHits.pageAction;
        return action && action.id !== after && action.items[0]?.kind === kind &&
          (label === undefined || action.items[0].label === label) && action;
      }, { after, label, kind }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const back = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'back'), id);
      const rotate = async (side: 'left' | 'unspecified') => {
        const { width, height } = side === 'left' ? { width: 678, height: 466 } : { width: 466, height: 678 };
        await page.evaluate(({ side, width, height }) => {
          const frame = window.__polarisIosViewport!;
          window.__polarisIosViewport = { ...frame, sequence: frame.sequence + 1,
            value: { ...frame.value, width, height, verticalBarSide: side } };
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        }, { side, width, height });
        await page.setViewportSize({ width, height });
      };
      const service = page.getByRole('button', { name: /^Netflix:/ });
      const detail = page.getByRole('dialog', { name: 'Netflix', exact: true });
      const webClose = async (dialog: typeof detail, name = '关闭') => {
        const control = dialog.getByRole('button', { name, exact: true });
        await control.waitFor();
        expect(await control.evaluate(el => el.closest('[data-ios-page-action-native]') === null)).toBe(true);
        await control.click();
        await dialog.waitFor({ state: 'detached' });
      };
      await service.click();
      await webClose(detail);
      expect(await service.evaluate(button => button === document.activeElement)).toBe(true);

      const outbounds = page.locator('.h-outbounds-all');
      const sheet = page.locator('.h-outbounds-sheet');
      await outbounds.click();
      await page.evaluate(() => (window as any).__ruleHits.openForm());
      const form = page.getByRole('dialog', { name: 'Scroll fixture' });
      expect(await form.getAttribute('data-compact')).toBe('');
      await page.evaluate(() => (window as any).__ruleHits.back());
      await form.waitFor({ state: 'detached' });
      await webClose(sheet);
      expect(await outbounds.evaluate(button => button === document.activeElement)).toBe(true);

      const node = page.locator('.h-nodelead');
      await node.click();
      await webClose(page.getByRole('dialog', { name: '节点列表', exact: true }));
      expect(await node.evaluate(el => el === document.activeElement)).toBe(true);

      await page.locator('.h-rulehits-all').click();
      await webClose(page.locator('.h-rulehits-sheet'));

      await page.locator('[data-home-card="host-traffic-top"] [aria-haspopup="dialog"]').click();
      const ranking = page.getByRole('dialog', { name: '流量 TOP', exact: true });
      const host = ranking.getByRole('button', { name: /host-49\.example/ });
      await host.click();
      const subject = page.getByRole('dialog', { name: 'host-49.example', exact: true });
      const menu = await request('', '返回');
      expect(await present(menu.id)).toBe(true);
      await subject.getByRole('button', { name: '加入已有规则…', exact: true }).click();
      expect(await present(menu.id)).toBe(false);
      await back(menu.id);
      expect(await subject.locator('.h-sheettitle').innerText()).toBe('加入已有规则');
      const child = await request(menu.id, '返回');
      expect(await present(child.id)).toBe(true);
      expect(await subject.locator('.h-sheetclose').evaluate(el => el.getClientRects().length)).toBe(0);
      await back(child.id);
      await subject.getByRole('button', { name: '加入已有规则…', exact: true }).waitFor();
      const resumed = await request(child.id, '返回');
      expect(await present(resumed.id)).toBe(true);
      await back(resumed.id);
      await ranking.waitFor();
      await expect.poll(() => host.evaluate(el => el === document.activeElement)).toBe(true);
      await webClose(ranking);

      await page.evaluate(() => (window as any).__ruleHits.openForm());
      const draft = form.getByRole('textbox', { name: 'Scroll text' });
      const picker = form.getByRole('combobox', { name: 'Scroll choices' });
      const choices = page.getByRole('dialog', { name: 'Scroll choices' });
      await draft.fill('Unsaved form draft');
      await picker.click();
      await choices.waitFor();
      await page.waitForFunction(() => document.activeElement?.matches('.m-select-panel [aria-selected="true"]'));
      for (const [key, focused] of [['Home', 'Choice 0'], ['ArrowUp', 'Choice 59'], ['ArrowDown', 'Choice 0'], ['End', 'Choice 59']]) {
        await page.keyboard.press(key);
        expect(await choices.getByRole('option', { name: focused, exact: true }).evaluate(el => el === document.activeElement)).toBe(true);
      }
      await webClose(choices);
      expect(await picker.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await picker.innerText()).toContain('Choice 0');
      expect(await draft.inputValue()).toBe('Unsaved form draft');

      await page.evaluate(() => (window as any).__ruleHits.disableOptions());
      await picker.click();
      await choices.waitFor();
      await page.waitForFunction(() => document.activeElement?.matches('.m-select-panel [role="listbox"]'));
      await page.keyboard.press('Tab');
      expect(await choices.getByRole('button', { name: '关闭', exact: true }).evaluate(el => el === document.activeElement)).toBe(true);
      await rotate('unspecified');
      expect(await present(resumed.id)).toBe(false);
      await webClose(choices);
      expect(await draft.inputValue()).toBe('Unsaved form draft');
      await rotate('left');
      await webClose(form, 'Close');
      await page.evaluate(() => window.dispatchEvent(new Event('polaris:ios-tab-navigation-unavailable')));
      await service.click();
      await detail.getByRole('button', { name: '关闭' }).click();
      await detail.waitFor({ state: 'detached' });
      expect(await service.evaluate(button => button === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  }, 30_000);

  it('close paths restore focus, updates stay live, and named/fallback keys retain exact identity', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } }); await page.goto(origin+'/__rule-hits');
    const trigger = page.locator('.h-rulehits-all'), sheet = page.locator('.h-rulehits-sheet');
    for (const method of ['Escape','x','back','scrim']) {
      await trigger.click(); await sheet.waitFor();
      for (let index=0;index<35;index++) { await page.keyboard.press('Tab'); expect(await sheet.evaluate(el => el.contains(document.activeElement))).toBe(true); }
      if (method==='x') await sheet.locator('.m-sheet-close').click();
      else if (method==='back') await page.evaluate(() => (window as any).__ruleHits.back());
      else if (method==='scrim') await page.locator('.h-scrim').click({position:{x:4,y:4}});
      else await page.keyboard.press('Escape');
      await sheet.waitFor({state:'detached'}); expect(await trigger.evaluate(el => el===document.activeElement)).toBe(true);
    }
    await trigger.click(); await sheet.waitFor();
    await page.evaluate(() => (window as any).__ruleHits.setHits([{key:'named:直连',rule:'直连',kind:'named',policy:'proxied',count:9},{key:'policy:direct',rule:'direct',kind:'policy',policy:'direct',count:3}]));
    await sheet.getByRole('button',{name:'直连 · 9',exact:true}).waitFor(); expect(await trigger.innerText()).toContain('2');
    await sheet.getByRole('button',{name:'直连 · 3',exact:true}).click(); await sheet.waitFor({state:'detached'});
    expect(await page.evaluate(() => (window as any).__ruleHits.picked)).toEqual({key:'policy:direct',label:'直连'});
    await trigger.click(); await sheet.waitFor();
    await page.evaluate(() => (window as any).__ruleHits.setHits([]));
    await sheet.getByRole('status').waitFor(); expect(await sheet.locator('.h-ringcell').count()).toBe(0);
    expect(await sheet.getByRole('status').innerText()).toBe('暂无活动连接');
    await page.keyboard.press('Escape'); await sheet.waitFor({state:'detached'}); expect(await trigger.count()).toBe(0);
    await page.close();
  }, 30_000);
});
