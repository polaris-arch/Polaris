import path from 'node:path';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

const root=path.resolve(import.meta.dirname,'../../../..');
const entry=`
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { ResourcesSegment } from '/src/mobile/screens/rules/ResourcesSegment';
import { MobileShell } from '/src/mobile/MobileShell';
import { installAndroidFoldLayout } from '/src/mobile/ios-layout';
import { useConfirmTwice } from '/src/lib/confirm-twice';
import i18n,{i18nReady} from '/src/i18n';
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
 {id:'failed',name:'external-custom-rules-resource-with-a-very-long-name-for-layout-review',builtin:false,references:21,size:123456,failed:true},
 {id:'download',name:'自定义更新中的资源',builtin:false,references:2,size:123456,progress:.83},
];
function Fixture() {
 const [sheetId,setSheetId]=useState(null);
 const [cancelled,setCancelled]=useState(null);
 const [updatingAll,setUpdatingAll]=useState(false);
 const {armed,confirmTwice}=useConfirmTwice();
 return <MobileShell active="rules" onSelect={noop}><div className="mr-screen">
 <ResourcesSegment t={(key,vars)=>i18n.t(key,vars)} source="all" onSourceChange={noop} loading={false} error={false}
  groups={[{key:'Geosite',label:'Geosite',rows:rows.map(row=>row.id===cancelled?{...row,progress:undefined,cancelled:true}:row)}]} updatingAll={updatingAll} updatingIds={new Set(['builtin','download'])}
  onUpdateAll={()=>setUpdatingAll(true)} onResetBuiltin={()=>confirmTwice('reset',()=>{document.body.dataset.didReset='true';})}
  resetConfirming={armed==='reset'} onUpdateOne={noop}
  autoUpdatePolicy={i18n.t('mobileSettings.update.ruleResourceManual')}
  onAutoUpdateSettings={()=>{document.body.dataset.openedSettings='true';}}
  onCancel={(id)=>{setSheetId(null);setCancelled(id);}} onDelete={noop}
  errorOf={key=>key==='res:failed'?'更新失败，请检查网络后重试。':undefined} deleteConfirmingId={null}
  sheetId={sheetId} onOpenSheet={setSheetId} onCatalog={noop} onUrlDownload={noop}/>
 </div></MobileShell>;
}
createRoot(document.getElementById('root')).render(<Fixture/>);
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
    const body=row.querySelector('.rc-row-body')!,status=row.querySelector('.rc-status')!,bar=row.querySelector('.mr-progress'),actions=row.querySelector('.rc-row-actions')!;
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
    expect(geometry[0].top).toBe(geometry[1].top);
    const hinge={kind:'division' as const,orientation:'vertical' as const,x:495,y:0,width:40,height:844};
    await page.evaluate(hinge=>{
     window.__polarisAndroidViewport={sequence:1,value:{width:innerWidth,height:innerHeight,verticalBarSide:'unspecified',reservedRegions:[hinge]}};
     window.dispatchEvent(new Event('polaris-android-viewport-change'));
    },hinge);
    await page.locator('.rc-section[data-ios-reserved-adjusted]').waitFor();
    const clearOfHinge=async (selector:string)=>{
     for(const element of await page.locator(selector).all()){
      const box=(await element.boundingBox())!;
      expect(box.x+box.width<=hinge.x||box.x>=hinge.x+hinge.width).toBe(true);
     }
    };
    await clearOfHinge('.rc-row, .rc-more, .rc-source, .rc-icon');
    const active=page.locator('.rc-row').last();
    await active.locator('.rc-more').click();
    await clearOfHinge('.mr-sheet');
    const close=page.getByRole('dialog').locator('.m-sheet-heading .m-sheet-close');
    expect(await close.getAttribute('data-ios-page-layer')).toBeTruthy();
    await close.click();
    expect(await active.locator('.rc-more').evaluate(el=>el===document.activeElement)).toBe(true);
    await active.locator('.rc-more').click();
    await page.getByRole('dialog').locator('.mr-sheet-item').getByText('取消',{exact:true}).click();
    await active.getByText('已取消',{exact:true}).waitFor();
    expect(await active.getByRole('progressbar').count()).toBe(0);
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
   const page=await browser.newPage({locale,viewport:{width:480,height:844}});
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
});
