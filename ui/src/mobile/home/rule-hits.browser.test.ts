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
import i18n, { i18nReady } from '/src/i18n';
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
const fixture=window.__ruleHits={back:dismissTop,picked:null};
const iosActions = location.search === '?ios-actions';
if (iosActions) {
 document.documentElement.dataset.mobileOs = 'ios';
 window.__polarisIosViewport = { sequence: 1, documentId: crypto.randomUUID(), value: {
  width: 678, height: 466, isPad: false, reservedRegions: [], verticalBarSide: 'left',
  verticalBarLayout: { frame: { x: 0, y: 52, width: 80, height: 414 } },
 } };
 api.app.setTabNavigation = async ({ pageAction }) => {
  fixture.pageAction = pageAction;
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
  newRuleAction:'proxy',onNewRuleAction:noop,newRuleRemarks:'',onNewRuleRemarks:noop,ruleRemarksHint:'',onCreateRule:noop,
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
      const policy = page.locator('[data-home-card="mode-chips"]');
      const group = policy.getByRole('group', { name: '分流策略' });
      const title = (await policy.getByText('分流策略', { exact: true }).boundingBox())!;
      const choices = (await group.boundingBox())!;
      const nodeHeading = (await page.locator('.h-control-panel .h-nodetop').boundingBox())!;
      const insideRight = await policy.evaluate(el => el.getBoundingClientRect().right - parseFloat(getComputedStyle(el).paddingRight));
      expect(Math.abs(title.x - nodeHeading.x)).toBeLessThanOrEqual(1);
      expect(Math.abs(insideRight - choices.x - choices.width)).toBeLessThanOrEqual(1);
      expect(title.x + title.width).toBeLessThanOrEqual(choices.x);
      if (scale === 1) expect(Math.abs(title.y + title.height / 2 - choices.y - choices.height / 2)).toBeLessThanOrEqual(1);
      if (width === 1040) {
        const panel = (await page.locator('.h-control-panel').boundingBox())!;
        const node = (await page.locator('[data-home-card="node-status-card"]').boundingBox())!;
        const above = choices.y - (node.y + node.height), below = panel.y + panel.height - (choices.y + choices.height);
        expect(Math.abs(above - below)).toBeLessThanOrEqual(1);
      }
      const buttons = group.getByRole('button');
      expect(await buttons.allTextContents()).toEqual(['智能', '全局', '直连']);
      if (scale === 1) expect(await buttons.evaluateAll(els => new Set(els.map(el => el.getBoundingClientRect().top)).size)).toBe(1);
      const pressed = group.locator('button[aria-pressed="true"]');
      expect(await pressed.allTextContents()).toEqual(['智能']);
      for (const label of ['全局', '直连', '智能']) {
        const choice = group.getByRole('button', { name: label, exact: true });
        const bounds = (await choice.boundingBox())!;
        expect(Math.min(bounds.width, bounds.height)).toBeGreaterThanOrEqual(44);
        await choice.tap({ position: { x: 4, y: 4 } });
        expect(await pressed.allTextContents()).toEqual([label]);
        expect(await buttons.evaluateAll(els => els.filter(el => {
          const style = getComputedStyle(el);
          return style.borderBottomWidth === '2px' && style.borderBottomStyle === 'solid' && style.borderBottomColor !== 'rgba(0, 0, 0, 0)';
        }).map(el => el.textContent))).toEqual([label]);
      }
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

  it('hidden scrollbar chrome leaves page, horizontal/vertical tracks, body portals and textarea scrolling intact', async () => {
    const page=await browser.newPage({viewport:{width:390,height:844}}); await page.goto(origin+'/__rule-hits');
    const track=page.locator('.h-rings'), scroller=page.locator('.m-scroll'); await track.waitFor();
    const hidden=async(selector:string)=>{
      expect(await page.locator(selector).evaluate(el=>getComputedStyle(el).scrollbarWidth)).toBe('none');
      expect(await page.locator(selector).evaluate(el=>getComputedStyle(el,'::-webkit-scrollbar').display)).toBe('none');
    };
    await hidden('.m-scroll'); await hidden('.h-rings');
    await scroller.hover({position:{x:5,y:15}}); await page.mouse.wheel(0,300);
    await page.waitForFunction(()=>document.querySelector('.m-scroll')!.scrollTop>0);
    await track.hover(); await page.mouse.wheel(350,0);
    await page.waitForFunction(()=>document.querySelector('.h-rings')!.scrollLeft>0);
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
    for (const [tag, bytes, share] of [['Proxy', '50 B', '50%'], ['Direct', '30 B', '30%'], ['Tailnet', '5 B', '5%'], ['Block', '0 B', '0%']]) {
      const row = body.locator('li').filter({ has: page.getByText(tag, { exact: true }) });
      expect(await row.locator('.h-legendval').innerText()).toBe(bytes+' '+share);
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

  it('uses the native top-layer action for Home sheets, with Web and focus fallback', async () => {
    const page = await browser.newPage({ viewport: { width: 678, height: 466 } });
    try {
      await page.goto(origin + '/__rule-hits?ios-actions');
      const request = (after = '', label?: string, kind: 'close' | 'back' = 'close') => page.waitForFunction(({ after, label, kind }) => {
        const action = (window as any).__ruleHits.pageAction;
        return action && action.id !== after && action.items[0]?.kind === kind &&
          (label === undefined || action.items[0].label === label) && action;
      }, { after, label, kind }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const close = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'close'), id);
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
      await service.click();
      const serviceAction = await request();
      expect(await detail.getByRole('button', { name: '关闭' }).count()).toBe(1);
      expect(await present(serviceAction.id)).toBe(true);
      expect(await detail.getByRole('button', { name: '关闭' }).count()).toBe(0);
      await close(serviceAction.id);
      await detail.waitFor({ state: 'detached' });
      expect(await service.evaluate(button => button === document.activeElement)).toBe(true);

      const outbounds = page.locator('.h-outbounds-all');
      const sheet = page.locator('.h-outbounds-sheet');
      await outbounds.click();
      const outboundAction = await request(serviceAction.id);
      expect(await present(outboundAction.id)).toBe(true);
      expect(await present(serviceAction.id)).toBe(false);
      await close(serviceAction.id);
      expect(await sheet.isVisible()).toBe(true);
      await page.evaluate(() => (window as any).__ruleHits.openForm());
      const form = page.getByRole('dialog', { name: 'Scroll fixture' });
      const formAction = await request(outboundAction.id);
      expect(await form.getAttribute('data-compact')).toBe('');
      expect(await present(outboundAction.id)).toBe(false);
      expect(await present(formAction.id)).toBe(true);
      await page.evaluate(() => (window as any).__ruleHits.back());
      await form.waitFor({ state: 'detached' });
      const resumed = await request(formAction.id);
      expect(await present(resumed.id)).toBe(true);
      await close(resumed.id);
      await sheet.waitFor({ state: 'detached' });
      expect(await outbounds.evaluate(button => button === document.activeElement)).toBe(true);

      const node = page.locator('.h-nodelead');
      await node.click();
      const nodes = await request(resumed.id, '关闭');
      expect(await present(nodes.id)).toBe(true);
      await close(nodes.id);
      await page.getByRole('dialog', { name: '节点列表', exact: true }).waitFor({ state: 'detached' });
      expect(await node.evaluate(el => el === document.activeElement)).toBe(true);

      await page.locator('.h-rulehits-all').click();
      const rules = await request(nodes.id, '关闭');
      expect(await present(rules.id)).toBe(true);
      await close(rules.id);
      await page.locator('.h-rulehits-sheet').waitFor({ state: 'detached' });

      await page.locator('[data-home-card="host-traffic-top"] [aria-haspopup="dialog"]').click();
      const rankClose = await request(rules.id, '关闭');
      expect(await present(rankClose.id)).toBe(true);
      const ranking = page.getByRole('dialog', { name: '流量 TOP', exact: true });
      const host = ranking.getByRole('button', { name: /host-49\.example/ });
      await host.click();
      const subject = page.getByRole('dialog', { name: 'host-49.example', exact: true });
      let menu = await request(rankClose.id, '返回', 'back');
      for (const [button, title] of [['新建规则', '新建规则'], ['加入已有规则…', '加入已有规则']]) {
        expect(await present(menu.id)).toBe(true);
        await subject.getByRole('button', { name: button, exact: true }).click();
        expect(await present(menu.id)).toBe(false);
        await back(menu.id);
        expect(await subject.locator('.h-sheettitle').innerText()).toBe(title);
        const child = await request(menu.id, '返回', 'back');
        expect(await present(child.id)).toBe(true);
        expect(await subject.locator('.h-sheetclose').evaluate(el => el.getClientRects().length)).toBe(0);
        await back(child.id);
        await subject.getByRole('button', { name: button, exact: true }).waitFor();
        menu = await request(child.id, '返回', 'back');
      }
      expect(await present(menu.id)).toBe(true);
      await back(menu.id);
      await ranking.waitFor();
      await expect.poll(() => host.evaluate(el => el === document.activeElement)).toBe(true);
      const rankAgain = await request(menu.id, '关闭');
      expect(await present(rankAgain.id)).toBe(true);
      await close(rankAgain.id);
      await ranking.waitFor({ state: 'detached' });

      await page.evaluate(() => (window as any).__ruleHits.openForm());
      const nestedFormAction = await request(rankAgain.id, 'Close');
      expect(await present(nestedFormAction.id)).toBe(true);
      const draft = form.getByRole('textbox', { name: 'Scroll text' });
      const picker = form.getByRole('combobox', { name: 'Scroll choices' });
      const choices = page.getByRole('dialog', { name: 'Scroll choices' });
      await draft.fill('Unsaved form draft');
      await picker.click();
      const pickerAction = await request(nestedFormAction.id, '关闭');
      expect(await present(pickerAction.id)).toBe(true);
      expect(await present(nestedFormAction.id)).toBe(false);
      await page.waitForFunction(() => document.activeElement?.matches('.m-select-panel [aria-selected="true"]'));
      for (const [key, focused] of [['Home', 'Choice 0'], ['ArrowUp', 'Choice 59'], ['ArrowDown', 'Choice 0'], ['End', 'Choice 59']]) {
        await page.keyboard.press(key);
        expect(await choices.getByRole('option', { name: focused, exact: true }).evaluate(el => el === document.activeElement)).toBe(true);
      }
      expect(await choices.getByRole('button', { name: '关闭' }).count()).toBe(0);
      await close(pickerAction.id);
      await choices.waitFor({ state: 'detached' });
      expect(await picker.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await picker.innerText()).toContain('Choice 0');
      expect(await draft.inputValue()).toBe('Unsaved form draft');

      await page.evaluate(() => (window as any).__ruleHits.disableOptions());
      await picker.click();
      const rotated = await request(pickerAction.id, '关闭');
      expect(await present(rotated.id)).toBe(true);
      await page.waitForFunction(() => document.activeElement?.matches('.m-select-panel [role="listbox"]'));
      await page.keyboard.press('Tab');
      expect(await choices.evaluate(el => el === document.activeElement)).toBe(true);
      await rotate('unspecified');
      const webClose = choices.getByRole('button', { name: '关闭' });
      await webClose.waitFor();
      await close(rotated.id);
      expect(await choices.isVisible()).toBe(true);
      await webClose.click();
      await choices.waitFor({ state: 'detached' });
      expect(await draft.inputValue()).toBe('Unsaved form draft');
      await rotate('left');
      const formResumed = await request(rotated.id, 'Close');
      expect(await present(formResumed.id)).toBe(true);
      await close(formResumed.id);
      await form.waitFor({ state: 'detached' });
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
