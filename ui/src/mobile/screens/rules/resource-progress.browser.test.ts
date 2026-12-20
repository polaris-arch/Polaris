import path from 'node:path';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

const root=path.resolve(import.meta.dirname,'../../../..');
const entry=`
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { mockIPC } from '@tauri-apps/api/mocks';
import { ResourcesSegment } from '/src/mobile/screens/rules/ResourcesSegment';
import { MobileShell } from '/src/mobile/MobileShell';
import { installAndroidFoldLayout } from '/src/mobile/ios-layout';
import { useConfirmTwice } from '/src/lib/confirm-twice';
import i18n,{i18nReady,syncLanguageChoice} from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/screens/rules/rules-screen.css';
import '/src/mobile/redesign.css';
import '/src/mobile/screens/rules/rules-redesign.css';
await i18nReady;
if(new URLSearchParams(location.search).has('fold')){
 document.documentElement.dataset.mobileOs='android';
 installAndroidFoldLayout();
}
const noop=()=>{};
const rows=[
 {id:'builtin',name:'智能分流 · 工作服务与备用域名规则资源名称（长名称布局验收）',builtin:true,references:0,size:123456,progress:.47},
 {id:'failed',name:'external-custom-rules-resource-with-a-very-long-name-for-layout-review',builtin:false,references:1,refDetails:[{kind:'route',label:'Example routing rule'}],size:123456,failed:true},
 {id:'download',name:'自定义更新中的资源',builtin:false,references:2,size:123456,progress:.83},
];
function Fixture() {
 const [cancelled,setCancelled]=useState(null);
 const [deleted,setDeleted]=useState(null);
 const [updatingAll,setUpdatingAll]=useState(false);
 const {armed,confirmTwice,reset}=useConfirmTwice();
 return <MobileShell active="rules" onSelect={noop}><div className="mr-screen">
 <ResourcesSegment t={(key,vars)=>i18n.t(key,vars)} source="all" onSourceChange={noop} loading={false} error={false}
  groups={[{key:'Geosite',label:'Geosite',rows:rows.filter(row=>row.id!==deleted).map(row=>row.id===cancelled?{...row,progress:undefined,cancelled:true}:row)}]} updatingAll={updatingAll} updatingIds={new Set(['builtin','download'])}
  onUpdateAll={()=>setUpdatingAll(true)} onResetBuiltin={()=>confirmTwice('reset',()=>{document.body.dataset.didReset='true';})}
  onCancelResetBuiltin={reset} resetConfirming={armed==='reset'} onUpdateOne={noop}
  autoUpdatePolicy={i18n.t('mobileSettings.update.ruleResourceManual')} autoUpdateStatus="manual" sourceCounts={{all:3,builtin:1,external:2}}
  onAutoUpdateSettings={()=>{document.body.dataset.openedSettings='true';}}
  onCancel={(id)=>setCancelled(id)} onDelete={id=>confirmTwice('delete:'+id,()=>setDeleted(id))}
  errorOf={key=>key==='res:failed'?'更新失败，请检查网络后重试。':undefined} deleteConfirmingId={armed?.startsWith('delete:')?armed.slice(7):null}
  onCatalog={noop} onUrlDownload={noop}/>
 </div></MobileShell>;
}
const dockTest = new URLSearchParams(location.search).get('dock');
const app = createRoot(document.getElementById('root'));
if (dockTest) {
 const { IPC_CHANNELS } = await import('/src/domain/ipc-channels');
 const { DEMO_CONFIG } = await import('/harness-fixture');
 const updateTest = new URLSearchParams(location.search).has('update');
 const testResource = { id:'test-geo', name:'test-geo', category:'geosite', builtin:true };
 window.addEventListener('fixture-language', event => syncLanguageChoice(event.detail));
 document.body.dataset.resetCalls = '0';
 mockIPC(command => {
  if (command === IPC_CHANNELS.RULE_RESOURCES_RESET_BUILTIN) {
   document.body.dataset.resetCalls = String(Number(document.body.dataset.resetCalls) + 1);
   return { success: true, data: { ok: true, repairedTags: ['geosite-cn'] } };
  }
  if (updateTest && command === IPC_CHANNELS.RULE_RESOURCES_LIST) return { success:true, data:[testResource] };
  if (command === IPC_CHANNELS.RULE_RESOURCES_UPDATE_BUILTIN || command === IPC_CHANNELS.RULE_RESOURCES_DOWNLOAD) {
   const failed = { id:'test-geo', ok:false };
   return { success:true, data:command === IPC_CHANNELS.RULE_RESOURCES_DOWNLOAD ? [failed] : failed };
  }
  if (command === IPC_CHANNELS.RULE_RESOURCES_UPDATE_ALL) {
   return new Promise(resolve => window.addEventListener('fixture-complete-update', () => {
    resolve({ success:true, data:[{ id:'test-geo', ok:true }] });
   }, { once:true }));
  }
  if (command === IPC_CHANNELS.PROXY_GET_STATUS) return { success: true, data: { running: false } };
  if (command === IPC_CHANNELS.CONFIG_GET) return { success: true, data: DEMO_CONFIG };
  return { success: true, data: [] };
 }, { shouldMockEvents: true });
 if (dockTest === 'desktop') {
  const { ResourcesScreen } = await import('/src/components/screens/resources/ResourcesScreen');
  const { Toaster } = await import('/src/components/layout/Toaster');
  const { FloatingActionDock } = await import('/src/shared/FloatingActions');
  await import('/src/styles/index.css');
  function DesktopFixture() {
   const [dock, setDock] = useState(null);
   return <main className="main"><FloatingActionDock.Provider value={dock}>
    <ResourcesScreen/><div className="floating-action-dock" ref={setDock}/><Toaster/>
   </FloatingActionDock.Provider></main>;
  }
  app.render(<DesktopFixture/>);
 } else {
  document.documentElement.dataset.mobileOs = 'android';
  const { MobileRulesScreen } = await import('/src/mobile/screens/rules/RulesScreen');
  const { MobileFormHost } = await import('/src/mobile/forms/MobileFormHost');
  const { MobileToaster } = await import('/src/mobile/MobileToaster');
  const { handleBackPress } = await import('/src/mobile/MobileApp');
  window.addEventListener('fixture-back', () => {
   document.body.dataset.backOutcome = handleBackPress({ active: 'rules', goTo: noop, exit: noop, locked: false });
  });
  app.render(<MobileShell active="rules" onSelect={noop} toastHost={<MobileToaster/>}><MobileRulesScreen/><MobileFormHost/></MobileShell>);
 }
} else {
 app.render(<Fixture/>);
}
`;
let browser:Browser,origin:string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS==='1')('resource progress layout in real Chromium',()=>{
 setupViteBrowser('polaris-resource-progress-', root, {
   name:'resource-progress-fixture',resolveId(id){if(id==='/resource-progress-fixture.tsx')return id;},load(id){if(id==='/resource-progress-fixture.tsx')return entry;},
   configureServer(vite){vite.middlewares.use('/__resource-progress',async(_req,res)=>{res.setHeader('Content-Type','text/html');res.end(await vite.transformIndexHtml('/__resource-progress','<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/resource-progress-fixture.tsx"></script></html>'));});},
 }, (readyBrowser, readyOrigin) => {
   browser = readyBrowser;
   origin = readyOrigin;
 });
 it('status badges, errors and progress have separate space; long names and actions stay reachable',async()=>{
  for(const [width,scale] of [[320,1],[390,1],[1040,1],[320,2]]){
   const page=await browser.newPage({locale:'zh-CN',viewport:{width,height:844}});await page.goto(origin+'/__resource-progress'+(width===1040?'?fold':''));await page.locator('.rc-row').first().waitFor();
   await page.evaluate(scale=>{document.documentElement.style.setProperty('--font-scale',String(scale));document.documentElement.dataset.theme='dark';},scale);
   const geometry=await page.locator('.rc-row').evaluateAll(rows=>rows.map(row=>{
    const body=row.querySelector('.rc-row-body')!,status=row.querySelector('.rc-status')??row.querySelector('.rc-meta')!,bar=row.querySelector('.mr-progress'),actions=row.querySelector('.rc-row-actions')!;
    const b=body.getBoundingClientRect(),s=status.getBoundingClientRect(),a=actions.getBoundingClientRect(),p=bar?.getBoundingClientRect();
    return {top:row.getBoundingClientRect().top,gap:p?p.top-s.bottom:null,barHeight:p?.height,barBottom:p?.bottom,bodyBottom:b.bottom,bodyRight:b.right,actionLeft:a.left,rowWidth:row.clientWidth,rowScrollWidth:row.scrollWidth};
   }));
   console.log(JSON.stringify({width,scale,geometry}));
   for(const row of geometry){
    if(row.gap!==null){expect(row.gap).toBeGreaterThanOrEqual(8);expect(row.barHeight).toBe(4);expect(row.barBottom).toBeLessThanOrEqual(row.bodyBottom);}
    expect(row.bodyRight).toBeLessThanOrEqual(row.actionLeft);expect(row.rowScrollWidth).toBeLessThanOrEqual(row.rowWidth);
   }
   expect(await page.locator('[role="progressbar"]').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('aria-valuenow')))).toEqual(['47','83']);
   expect(await page.locator('.rc-status-item.warn').innerText()).toBe('更新失败');
   expect(await page.locator('.mr-error').innerText()).toContain('更新失败，请检查网络后重试。');
   expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBe(width);
   if(width===1040){
    // p107 keeps a single reading order inside each category, even at wide widths.
    expect(geometry[0].top).toBeLessThan(geometry[1].top);
    const hinge={kind:'division' as const,orientation:'vertical' as const,x:495,y:0,width:40,height:844};
    await page.evaluate(hinge=>{
     window.__polarisAndroidViewport={sequence:1,value:{width:innerWidth,height:innerHeight,verticalBarSide:'unspecified',reservedRegions:[hinge]}};
     window.dispatchEvent(new Event('polaris-android-viewport-change'));
    },hinge);
    await page.locator('html[data-fold-posture=book]').waitFor({state:'attached',timeout:5000});
    // The host may already place the entire page off the hinge; verify the rendered boxes.
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const clearOfHinge=async (selector:string)=>{
     for(const element of await page.locator(selector).all()){
      const box=(await element.boundingBox())!;
      expect(box.x+box.width<=hinge.x||box.x>=hinge.x+hinge.width).toBe(true);
     }
    };
    await clearOfHinge('.rc-row, [data-res-inline], .rc-source, .rc-icon');
    const ref = page.locator('.rc-row').nth(1).locator('.rc-reference-info');
    await ref.click();
    const details = page.getByRole('dialog').filter({ hasText: 'Example routing rule' });
    await details.waitFor();
    await clearOfHinge('.mr-sheet');
    await page.keyboard.press('Escape');
    await details.waitFor({state:'hidden'});

    const active=page.locator('.rc-row').last();
    await expect.poll(() => ref.evaluate(el => el === document.activeElement)).toBe(true);
    const cancel=active.locator('[data-res-inline="cancel"]');
    expect(await cancel.getAttribute('aria-label')).toContain('取消');
    await cancel.click();
    await active.getByText('已取消',{exact:true}).waitFor();
    expect(await active.getByRole('progressbar').count()).toBe(0);
    expect(await page.locator('.rc-row').first().locator('[data-res-inline="delete"]').count()).toBe(0);
    const external=page.locator('.rc-row').nth(1);
    const remove=external.locator('[data-res-inline="delete"]');
    await remove.click();
    await expect.poll(() => remove.getAttribute('class')).toContain('confirming');
    expect(await external.locator('.rc-inline-confirm[role=status]').count()).toBe(1);
    expect(await external.locator('.rc-origin').innerText()).toBe('外置');
    await remove.click();
    await page.getByText('external-custom-rules-resource-with-a-very-long-name-for-layout-review',{exact:true}).waitFor({state:'hidden'});

   } else {
    expect(geometry[0].top).toBeLessThan(geometry[1].top);
   }
   if(process.env.POLARIS_RESOURCE_SCREENSHOTS==='1')await page.screenshot({path:path.resolve(root,'test-results/resource-progress-layout-theme-'+width+(scale===2?'-font2':'')+'.png')});
   await page.close();
  }
 },30_000);
 it('shares the source row when space allows and keeps localized resource actions reachable',async()=>{
  for(const locale of ['zh-CN','zh-TW','en-US','ru','fa']){
   const {resources}=await import(`@/i18n/locales/${locale}.json`).then(module=>module.default);
   const page=await browser.newPage({ reducedMotion: 'reduce', locale,viewport:{width:740,height:844}});
   try{
    await page.goto(origin+'/__resource-progress');
    const gear=page.getByRole('button',{name:resources.autoUpdateSettings,exact:true});
    const update=page.getByRole('button',{name:resources.updateAll,exact:true});
    const reset=page.getByRole('button',{name:resources.resetBuiltin,exact:true});
    const selected=page.locator('.rc-source[aria-pressed=true]');
    await update.waitFor();
    expect(await page.locator('html').getAttribute('dir')).toBe(locale==='fa'?'rtl':'ltr');
    const centerY=async (button:typeof update)=>button.evaluate(element=>{
     const box=element.getBoundingClientRect();return box.top+box.height/2;
    });
    expect(await centerY(gear)).toBe(await centerY(selected));
    expect(await centerY(update)).toBe(await centerY(selected));
    expect(await centerY(reset)).toBe(await centerY(selected));
    const [gearBox, updateBox] = await Promise.all([gear.boundingBox(), update.boundingBox()]);
    expect(gearBox!.x < updateBox!.x).toBe(locale !== 'fa');
    const status = page.locator('.rc-toolbar-update');
    await expect.poll(() => status.locator('.rc-update-state').innerText()).toBe(resources.autoUpdateOffLabel);
    const info = status.locator('.m-info-trigger');
    await info.click();
    const explanation = page.getByRole('dialog', { name: resources.autoUpdateOffLabel });
    await explanation.waitFor();
    expect((await explanation.locator('.m-info-body').innerText()).trim().length).toBeGreaterThan(0);
    await page.keyboard.press('Escape');
    await explanation.waitFor({ state: 'hidden' });
    await expect.poll(() => info.evaluate(el => el === document.activeElement)).toBe(true);
    await page.setViewportSize({width:320,height:844});
    await page.evaluate(()=>document.documentElement.style.setProperty('--font-scale','2'));
    for(const button of [gear,update,reset]){
     const {x,width,height}=(await button.boundingBox())!;
     expect(width).toBeGreaterThanOrEqual(44);
     expect(height).toBeGreaterThanOrEqual(44);
     expect(x).toBeGreaterThanOrEqual(0);
     expect(x+width).toBeLessThanOrEqual(320);
    }
    expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBe(320);
    await gear.click();
    expect(await page.locator('body').getAttribute('data-opened-settings')).toBe('true');
    expect(await update.isEnabled()).toBe(true);
    await update.click();
    expect(await update.isDisabled()).toBe(true);
    await reset.click();
    expect(await page.locator('body').getAttribute('data-did-reset')).toBeNull();
    const confirm=page.getByRole('button',{name:resources.resetBuiltinConfirm,exact:true});
    expect(await confirm.innerText()).toBe(resources.resetBuiltinConfirm);
    await confirm.click();
    expect(await page.locator('body').getAttribute('data-did-reset')).toBe('true');
   }finally{await page.close();}
  }
 },30_000);

 it.each(['desktop', 'mobile'])('relocalizes the %s resource update in place and localizes its completion', async (dock) => {
  const page = await browser.newPage({ locale:'zh-CN', viewport:{width:dock === 'desktop' ? 1100 : 390,height:844} });
  page.setDefaultTimeout(5_000);
  try {
   const zh = (await import('@/i18n/locales/zh-CN.json')).default;
   const en = (await import('@/i18n/locales/en-US.json')).default;
   await page.goto(origin + '/__resource-progress?update&dock=' + dock);
   if (dock === 'mobile') await page.getByRole('tab', {name:zh.mobileRules.seg.resources}).click();
   await page.locator('.floating-actions-trigger').click();
   const update = dock === 'desktop' ? page.locator('.resource-dock-update')
     : page.getByRole('button', {name:zh.resources.updateAll,exact:true});
   await update.click();

   const toast = page.locator(dock === 'desktop' ? '#toast-stack .toast' : '.m-toast-host .m-toast');
   await expect.poll(() => toast.allTextContents()).toEqual([zh.resources.updateAllStarted]);
   await toast.evaluate(node => node.setAttribute('data-test-same-toast','true'));
   await page.evaluate(() => window.dispatchEvent(new CustomEvent('fixture-language', {detail:'en-US'})));
   await expect.poll(() => toast.allTextContents()).toEqual([en.resources.updateAllStarted]);
   expect(await toast.count()).toBe(1);
   expect(await toast.getAttribute('data-test-same-toast')).toBe('true');

   await page.evaluate(() => window.dispatchEvent(new Event('fixture-complete-update')));
   const result = en.resources.updateResult.success.replace('{{succeeded}}','1');
   await expect.poll(() => toast.allTextContents()).toEqual([result]);
   expect(await toast.count()).toBe(1);
   expect(await toast.getAttribute('data-test-same-toast')).toBe('true');
   await page.evaluate(() => window.dispatchEvent(new CustomEvent('fixture-language', {detail:'zh-CN'})));
   await expect.poll(() => toast.allTextContents()).toEqual([zh.resources.updateResult.success.replace('{{succeeded}}','1')]);
  } finally { await page.close(); }
 }, 15_000);

 it('keeps mobile resource errors visible in the current language', async () => {
  const page = await browser.newPage({ locale:'zh-CN', viewport:{width:390,height:844} });
  page.setDefaultTimeout(5_000);
  try {
   const zh = (await import('@/i18n/locales/zh-CN.json')).default;
   const failedMessage = (message:string) => message.replace('{{failed}}','1').replace('{{cancelled}}','0');
   await page.goto(origin + '/__resource-progress?update&dock=mobile');
   await page.getByRole('tab', {name:zh.mobileRules.seg.resources}).click();
   const row = page.locator('.rc-row').filter({hasText:'test-geo'});
   const rowError = row.locator('.mr-error');
   await row.locator('[data-res-inline="update"]').click();
   await expect.poll(() => rowError.textContent()).toBe(failedMessage(zh.resources.updateResult.failed));
   await page.locator('.floating-actions-trigger').click();
   await page.getByRole('button', {name:zh.resources.urlDownload,exact:true}).click();
   const form = page.getByRole('dialog', {name:zh.resources.urlDownload});
   const url = form.getByLabel(zh.resources.urlDlgUrlLabel);
   await url.fill('https://example.test/test-geo.srs');
   await form.getByRole('button', {name:zh.resources.urlDownload,exact:true}).click();
   const notice = page.locator('.m-form-notice');
   await expect.poll(() => notice.textContent()).toBe(zh.resCatalog.downloadAllFailed);

   for (const locale of ['en-US', 'zh-TW', 'ru', 'fa', 'zh-CN']) {
    const copy = (await import(`@/i18n/locales/${locale}.json`)).default;
    await page.evaluate(language => window.dispatchEvent(new CustomEvent('fixture-language', {detail:language})), locale);
    await expect.poll(() => notice.textContent()).toBe(copy.resCatalog.downloadAllFailed);
    await expect.poll(() => rowError.textContent()).toBe(failedMessage(copy.resources.updateResult.failed));
    expect(await page.locator('#mru-url').inputValue()).toBe('https://example.test/test-geo.srs');
   }
  } finally { await page.close(); }
 }, 15_000);

 it.each(['desktop', 'mobile'])('requires fresh reset confirmation after closing the %s resource dock', async (dock) => {
  const page = await browser.newPage({ locale: 'en-US', viewport: { width: dock === 'desktop' ? 1100 : 390, height: 844 } });
  try {
   const copy = (await import('@/i18n/locales/en-US.json')).default;
   await page.goto(origin + '/__resource-progress?dock=' + dock);
   if (dock === 'mobile') await page.getByRole('tab', { name: copy.mobileRules.seg.resources }).click();
   const trigger = page.locator('.floating-actions-trigger');
   const reset = page.locator('.floating-actions-panel button:is(.rc-reset, .resource-dock-reset)');
   const body = page.locator('body');
   await trigger.click();
   await reset.click();
   await expect.poll(() => reset.getAttribute('aria-label')).toBe(copy.resources.resetBuiltinConfirm);
   expect(await body.getAttribute('data-reset-calls')).toBe('0');

   if (dock === 'desktop') await page.keyboard.press('Escape');
   else {
    await page.evaluate(() => window.dispatchEvent(new Event('fixture-back')));
    expect(await body.getAttribute('data-back-outcome')).toBe('dismissed');
   }
   await expect.poll(() => trigger.getAttribute('aria-expanded')).toBe('false');
   await expect.poll(() => trigger.evaluate(el => el === document.activeElement)).toBe(true);
   await trigger.press('Enter');
   await expect.poll(() => trigger.getAttribute('aria-expanded')).toBe('true');
   await reset.press('Enter');
   expect(await body.getAttribute('data-reset-calls')).toBe('0');
   expect(await reset.getAttribute('aria-label')).toBe(copy.resources.resetBuiltinConfirm);
   await reset.press('Enter');
   await expect.poll(() => body.getAttribute('data-reset-calls')).toBe('1');
  } finally { await page.close(); }
 });
});
