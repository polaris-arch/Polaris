import path from 'node:path';
import { chromium, type Browser, type Locator } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
const root = path.resolve(import.meta.dirname, '../..');
const entry = `
import React, { StrictMode, useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { useTranslation } from 'react-i18next';
import { MobileSelect } from '/src/mobile/MobileSelect';
import { MobileInfo } from '/src/mobile/MobileInfo';
import { ActionSheet, SelectSheetPanel, SelectSheetTrigger } from '/src/mobile/screens/rules/Primitives';
import { RuleRow } from '/src/mobile/screens/rules/RuleRow';
import { FormSheet } from '/src/mobile/forms/FormSheet';
import { MobileShell, setPushedPage, usePushedPage } from '/src/mobile/MobileShell';
import { installMobileNavigator, navigateMobile } from '/src/mobile/navigate';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { toast } from '/src/lib/error-handler';
import { IPC_CHANNELS as C } from '/src/domain/ipc-channels';
import { dismissTop, useDismissableLayer } from '/src/mobile/back-stack';
import { SettingsHeader } from '/src/mobile/settings/SettingsChrome';
import { i18nReady, syncLanguageChoice } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/styles/materials.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/nodes/nodes.css';
import '/src/mobile/screens/rules/rules-screen.css';
import '/src/mobile/redesign.css';
await i18nReady;
const NodeScreen=location.search.includes('node-actions') && (await import('/src/mobile/nodes/MobileNodesScreen')).MobileNodesScreen;
const RulesScreen=location.search.includes('rule-actions') && (await import('/src/mobile/screens/rules/RulesScreen')).MobileRulesScreen;
const networkProfiles=location.search.includes('scene-rows') ? Array.from({length:12},(_,index)=>({
 id:'scene-'+index,name:'Test network '+(index+1),enabled:true,match:{ssids:['Fixture Wi-Fi '+(index+1)]},
})) : [];
const PendingBar=location.search.includes('pending-actions') && (await import('/src/mobile/MobilePendingBar')).MobilePendingBar;
if (PendingBar) {
 const {useStagedConfigStore}=await import('/src/store/staged-config-store');
 useStagedConfigStore.setState({entries:Array.from({length:location.search.includes('long-pending') ? 20 : 1},(_,i)=>({id:i===0?'fixture-draft':'fixture-draft-'+i,label:i===0?'Staged fixture change':'Change '+i}))});
}
const connectionActions=new URLSearchParams(location.search).has('connection-actions');
const FormHost=(NodeScreen || RulesScreen) && (await import('/src/mobile/forms/MobileFormHost')).MobileFormHost;
window.__sheetBack=dismissTop;
window.__sheetToast=()=>toast.info('Visible above details', {dismiss:{label:'Dismiss message'}});
const options=Array.from({length:40},(_,index)=>({id:String(index),label:'Option '+index}));
const defaults=new Set(['items']);
const groups=[{id:'items',label:'Choices',options:options.map(option=>({value:option.id,label:option.label}))}];
function App(){
 const [open,setOpen]=useState(false),[value,setValue]=useState('32'),[formClosed,setFormClosed]=useState(false),[actionOpen,setActionOpen]=useState(false);
 return <><MobileShell active="home" onSelect={()=>{}} toastHost={<MobileToaster/>}><p>Screen fixture</p></MobileShell>{formClosed?<p>Form closed</p>:<FormSheet title="Editing fixture" closeLabel="Close form" cancelLabel="Cancel edit" submitLabel="Save" onSubmit={()=>{}} onRequestClose={()=>setFormClosed(true)}>
  <input aria-label="Fixture text" />
  <button onClick={()=>setActionOpen(true)}>Open actions</button>
  {actionOpen && <ActionSheet title="Rule actions" closeLabel="Close actions" onClose={()=>setActionOpen(false)} actions={[{id:'first',label:'First action'},{id:'last',label:'Last action'}]} body={<MobileInfo title="Nested explanation" summary="Nested details" details={<p>Top-layer details</p>}/>} />}
  <MobileSelect aria-label="Simple choice" value={value} onChange={event=>setValue(event.currentTarget.value)}>{options.map(option=><option key={option.id} value={option.id}>{option.label}</option>)}</MobileSelect>
  <SelectSheetTrigger label="Grouped choice" value={value} options={options} open={open} onOpen={()=>setOpen(true)}/>
  <SelectSheetPanel label="Grouped choice" value={value} groups={groups} openGroupIds={defaults} open={open} onClose={()=>setOpen(false)} onSelect={id=>{setValue(id);setOpen(false);}} closeLabel="Close choice" note={<MobileInfo title="Choice explanation" summary="Short explanation" details={<p>Complete explanation</p>}/>}/>
 </FormSheet>}</>;
}

window.__reorders=[];
function DragFixture() {
 const [rows,setRows]=useState(['a','b','c','d']);
 return <div id="drag-list" style={{height:400,overflow:'auto',paddingTop:100}}>{rows.map((id,index)=><RuleRow key={id}
  rule={{id,type:'domain',values:[id+'.example'],action:'proxy',enabled:true,remarks:id}}
  index={index} enabled plane="route" isFirst={index===0} isLast={index===3} deleteConfirming={false} sheetOpen={false}
  t={key=>key} onOpenSheet={()=>{}} onToggle={()=>{}} onMove={()=>{}} onDuplicate={()=>{}} onDelete={()=>{}}
  error={id==='b'?'Variable height '.repeat(20):undefined}
  onReorder={(rule,to)=>{window.__reorders.push({id:rule.id,to});setRows(old=>{const next=old.filter(id=>id!==rule.id);next.splice(to,0,rule.id);return next;});}} />)}</div>;
}
function NativeConnectionActionsFixture() {
 const [segment,setSegment]=useState('active'),[detail,setDetail]=useState(null);
 const [page,setPage]=useState(1),[pages,setPages]=useState(3),[menu,setMenu]=useState(false);
 const closeDetail=()=>setDetail(null);
 const layer=useDismissableLayer(detail!==null,closeDetail);
 const description='Page '+page+' of '+pages;
 const select=next=>{setSegment(next);closeDetail();};
 return <section data-conn-scope="mobile-connections">
  <div data-ios-page-actions="" data-ios-page-id={segment}>
   <button data-ios-page-action="more" aria-label="Connection actions" onClick={()=>setMenu(true)}>More</button>
  </div>
  <button onClick={()=>select('active')}>Active connections</button>
  <button onClick={()=>select('ended')}>Ended connections</button>
  <button onClick={()=>select('logs')}>Logs</button>
  {segment==='logs' ? <>
   <button onClick={()=>{setPage(1);setPages(1);}}>Show one page</button>
   <span aria-live="polite">{description}</span>
   {pages>1 && <div data-ios-page-actions="" data-ios-page-action-part="logs" data-ios-page-action-value={description}>
    <button data-ios-page-action="previous" aria-label="Previous page" disabled={page===1} onClick={()=>setPage(page-1)}>Previous</button>
    <button data-ios-page-action="next" aria-label="Next page" disabled={page===pages} onClick={()=>setPage(page+1)}>Next</button>
   </div>}
  </> : <>
   <button onClick={()=>setDetail('A')}>Expand A</button>
   <button onClick={()=>setDetail('B')}>Expand B</button>
   {detail && <div>
    <p>Detail {detail}</p>
    <button data-ios-page-layer={layer} data-ios-page-id={segment+':'+detail} data-ios-page-action="collapse" aria-label="Collapse detail" onClick={closeDetail}>Collapse</button>
    <button onClick={()=>{document.body.dataset.disconnected='yes';}}>Disconnect</button>
   </div>}
  </>}
  {menu && <FormSheet title="Connections menu" closeLabel="Close menu" cancelLabel="Cancel" submitLabel="Done" onRequestClose={()=>setMenu(false)} onSubmit={()=>setMenu(false)} />}
 </section>;
}
function NativeTabsFixture() {
 const [active,setActive]=useState(NodeScreen?'nodes':RulesScreen?'rules':connectionActions?'connections':'home');
 const [locked,setLocked]=useState(false);
 const pageActionFixture=new URLSearchParams(location.search).has('page-action');
 const [dialog,setDialog]=useState(pageActionFixture);
 const {t}=useTranslation();
 const [confirm,setConfirm]=useState(false);
 const [closeLocked,setCloseLocked]=useState(false);
 window.__nativeTabs.closeLocked=setCloseLocked;
 const [theme,setTheme]=useState(location.search.includes('theme-hydration') ? undefined : 'system');
 window.__nativeTabs.theme=setTheme;
 const pushed=usePushedPage(active);
 const localizedHeader=new URLSearchParams(location.search).has('localized-back');
 const onBack=()=>setPushedPage(active,null);
 const pageLayer=useDismissableLayer(localizedHeader && pushed!==null,onBack,'bottom');
 useEffect(()=>installMobileNavigator(setActive),[]);
 return <>
  <MobileShell active={active} onSelect={setActive} locked={locked} uiTheme={theme}
    pendingBar={PendingBar ? <PendingBar /> : <button type="button">Apply pending changes</button>}>
   {NodeScreen && active==='nodes' ? <NodeScreen /> : RulesScreen && active==='rules' ? <RulesScreen /> : connectionActions && active==='connections' ? <NativeConnectionActionsFixture /> : <section className={localizedHeader ? 'ms-detail' : undefined} style={{minHeight:2000}}>
    <p data-active>{active}{pushed ? '/'+pushed : ''}</p>
    {pushed && (localizedHeader
      ? <SettingsHeader title="Settings fixture" onBack={onBack} backLabel={t('mobileSettings.back')} pageLayer={pageLayer} pageId={pushed}/>
      : <button onClick={onBack}>Back from detail</button>)}
    <button onClick={()=>setDialog(true)}>Open tab-blocking form</button>
    {location.search.includes('delayed-backdrop') && <MobileSelect aria-label="Theme test choice" value="32" onChange={()=>{}}>
      {options.map(option=><option key={option.id} value={option.id}>{option.label}</option>)}
    </MobileSelect>}
    <button onClick={()=>setLocked(value=>!value)}>{locked ? 'Unlock fixture' : 'Lock fixture'}</button>
   </section>}
  </MobileShell>
  {FormHost && <FormHost />}
  {dialog && <FormSheet title="Native tabs form" closeLabel="Close native tabs form" cancelLabel="Cancel" submitLabel="Save"
    closeLocked={closeLocked} onSubmit={()=>{}} onRequestClose={()=>pageActionFixture ? setConfirm(true) : setDialog(false)}>
    <button style={{visibility:'hidden'}}>Hidden fixture action</button>
    <button aria-hidden="true">Decorative fixture action</button>
    <button tabIndex={-1}>Pointer-only fixture action</button>
    <input aria-label="Native tabs text" />
  </FormSheet>}
  {confirm && <FormSheet compact title="Discard draft?" closeLabel="Keep editing" cancelLabel="Cancel" submitLabel="Discard"
    onSubmit={()=>{setConfirm(false);setDialog(false);}} onRequestClose={()=>setConfirm(false)} />}
 </>;
}
const root=createRoot(document.getElementById('root'));
if(location.search.includes('native-tabs')){
 document.documentElement.dataset.mobileOs=location.search.includes('android-theme')?'android':'ios';
 document.documentElement.dataset.theme=location.search.includes('android-theme')?'light':'dark';
 let sequence=0;
 let failures=0;
 let heldReply;
 let holdNextBackdrop=false;
 let callback=0;
 const documentId=crypto.randomUUID();
 const calls=[];
 window.__nativeTabs={
  calls,
  failNext(count){failures=count;},
  holdBackdrop(){holdNextBackdrop=true;},
  releaseBackdrop(){heldReply?.();},
  viewport(keyboard, identified=true, layout={}){window.__polarisIosViewport={sequence:++sequence,documentId:identified ? documentId : undefined,value:{
   width:390,height:844,keyboardVisibleBottom:keyboard ? 540 : 844,verticalBarSide:'unspecified',reservedRegions:[],
   isPad:false,horizontalSizeClass:'compact',verticalSizeClass:'regular',...layout,
  }};window.dispatchEvent(new Event('polaris-ios-viewport-change'));},
  intent(id){window.dispatchEvent(new CustomEvent('polaris:ios-tab-navigation-intent',{detail:{id}}));},
  unavailable(){window.dispatchEvent(new Event('polaris:ios-tab-navigation-unavailable'));},
  go(destination,page){return navigateMobile(destination,page);},
  language(choice='zh-CN'){return syncLanguageChoice(choice);},
  unmount(){root.unmount();},
 };
 window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}};
 window.__TAURI_INTERNALS__={transformCallback(){return ++callback;},invoke(command,args){
  if(command==='plugin:event|listen')return Promise.resolve(++callback);
  if(command===C.CONFIG_GET)return Promise.resolve({success:true,data:{servers:[],subscriptions:[],rules:[],networkProfiles,proxyMode:'smart',appRoutingEnabled:false}});
  if(command===C.APP_PRESETS_LIST)return Promise.resolve({success:true,data:[]});
  if(command!=='mobile_set_tab_navigation')return Promise.resolve({success:true});
  calls.push({...args,webButtons:document.querySelectorAll('.m-nav button').length});
  if(failures>0){failures--;return Promise.reject(new Error('Tabs transport unavailable'));}
  if(args.sheetBackdrop&&holdNextBackdrop){
   holdNextBackdrop=false;
   return new Promise(resolve=>{heldReply=()=>{heldReply=undefined;resolve({success:true,data:{managed:true}});};});
  }
  return Promise.resolve({success:true,data:{managed:!location.search.includes('unsupported')}});
 }};
 root.render(<StrictMode><NativeTabsFixture/></StrictMode>);
}else root.render(location.search.includes('drag')?<DragFixture/>:<App/>);
`;
let server: ViteDevServer; let browser: Browser; let origin: string;

function watchCoveredAction(action: Locator, overlay: string) {
  return action.evaluateHandle((button, overlay) => ({
    frames: new Promise<boolean[]>(resolve => {
      const hidden = () => button.getClientRects().length === 0 || getComputedStyle(button).visibility === 'hidden';
      const observer = new MutationObserver(() => {
        if (!document.querySelector(overlay)) return;
        observer.disconnect();
        requestAnimationFrame(() => {
          const first = hidden();
          requestAnimationFrame(() => resolve([first, hidden()]));
        });
      });
      observer.observe(document.body, { childList: true, subtree: true });
    }),
  }), overlay);
}

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('shared sheet focus in real Chromium', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'sheet-focus-fixture', resolveId(id) { if (id === '/sheet-focus-fixture.tsx') return id; },
      load(id) { if (id === '/sheet-focus-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__sheet-focus', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__sheet-focus', '<html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/sheet-focus-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen(); const address = server.httpServer!.address();
    if (!address || typeof address !== 'object') throw new Error('Vite did not bind');
    origin = 'http://127.0.0.1:' + address.port;
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });
  it('keeps Android system appearance live after hydration and releases it on unmount', async () => {
    const page = await browser.newPage({ colorScheme: 'light' });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&theme-hydration');
      await page.locator('.m-nav').waitFor();
      const setTheme = (theme: string) => page.evaluate(theme => (window as any).__nativeTabs.theme(theme), theme);
      const checkTheme = (theme: string) => page.waitForFunction(theme => document.documentElement.dataset.theme === theme, theme, { timeout: 3000 });
      await checkTheme('light');
      await setTheme('system');
      await checkTheme('light');
      await page.emulateMedia({ colorScheme: 'dark' });
      await checkTheme('dark');
      await page.evaluate(() => {
        document.documentElement.dataset.theme = 'light';
        document.dispatchEvent(new Event('visibilitychange'));
      });
      await checkTheme('dark');
      await page.emulateMedia({ colorScheme: 'light' });
      await checkTheme('light');
      await setTheme('dark');
      await checkTheme('dark');
      await page.emulateMedia({ colorScheme: 'dark' });
      await page.emulateMedia({ colorScheme: 'light' });
      await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      expect(await page.locator('html').getAttribute('data-theme')).toBe('dark');
      await setTheme('system');
      await checkTheme('light');
      await page.evaluate(() => (window as any).__nativeTabs.unmount());
      await page.emulateMedia({ colorScheme: 'dark' });
      await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
      expect(await page.locator('html').getAttribute('data-theme')).toBe('light');
    } finally { await page.close(); }
  });
  it('gives only the foremost full-screen page action to UIKit and restores its Web control on loss', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&page-action');
      const close = page.locator('button[data-ios-page-action][aria-label="Close native tabs form"]');
      await close.waitFor();
      expect(await close.isVisible()).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.length >= 2);
      expect(await close.isVisible()).toBe(true);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction)).toBeUndefined();
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        verticalBarSide: 'right', verticalBarLayout: {
          frame: { x: 310, y: 0, width: 80, height: 844 },
          statusBar: { x: 310, y: 0, width: 80, height: 72 },
        },
      }));
      const request = (after?: string, unlockedRtl = false) => page.waitForFunction(({ after, unlockedRtl }) => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action && action.id !== after && (!unlockedRtl || (action.rtl && action.items[0]?.disabled === false)) && action;
      }, { after, unlockedRtl }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'close'), id);
      const full = await request();
      expect(full.items).toEqual([{ kind: 'close', label: 'Close native tabs form', disabled: false }]);
      expect(await present(full.id)).toBe(true);
      expect(await close.isVisible()).toBe(false);
      expect(await close.evaluate(button => button.getClientRects().length)).toBe(0);
      const draft = page.getByRole('textbox', { name: 'Native tabs text' });
      await draft.fill('An unsaved draft');

      await page.setViewportSize({ width: 740, height: 800 });
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        width: 740, height: 700, keyboardVisibleBottom: 700, windowAspectRatio: 740 / 800,
        horizontalSizeClass: 'regular',
      }));
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1)?.pageAction);
      expect(await close.evaluate(button => button.getClientRects().length)).toBe(1);
      expect(await page.locator('.m-shell').getAttribute('data-navigation')).toBe('native');
      expect(await present(full.id)).toBe(false);
      await perform(full.id);
      const compact = page.getByRole('dialog', { name: 'Discard draft?' });
      expect(await compact.count()).toBe(0);
      expect(await draft.inputValue()).toBe('An unsaved draft');

      await page.setViewportSize({ width: 844, height: 460 });
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        width: 844, height: 460, keyboardVisibleBottom: 460, horizontalSizeClass: 'regular',
      }));
      const wide = await request(full.id);
      expect(await present(wide.id)).toBe(true);
      await page.getByRole('dialog', { name: 'Native tabs form' }).getByRole('button', { name: 'Save', exact: true }).focus();
      await page.keyboard.press('Tab');
      expect(await draft.evaluate(input => document.activeElement === input)).toBe(true);
      const duringConfirm = await watchCoveredAction(close, '[role="dialog"][aria-label="Discard draft?"]');
      await perform(wide.id);
      await compact.waitFor();
      expect(await duringConfirm.evaluate(probe => probe.frames)).toEqual([true, true]);
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1)?.pageAction);
      expect(await compact.locator('.m-sheet-close').isVisible()).toBe(true);
      expect(await compact.getByRole('button', { name: 'Cancel', exact: true }).isVisible()).toBe(true);
      expect(await compact.getByRole('button', { name: 'Discard', exact: true }).isVisible()).toBe(true);
      expect(await present(wide.id)).toBe(false);
      await page.evaluate(id => window.__polarisIosPageAction?.clear(id), wide.id);
      expect(await close.evaluate(button => {
        button.focus();
        return button.getClientRects().length === 0 && document.activeElement !== button;
      })).toBe(true);
      await compact.locator('.m-sheet-close').click();
      const restored = await request(wide.id);
      expect(await close.isVisible()).toBe(true);
      expect(await present(restored.id)).toBe(true);
      await page.evaluate(id => window.__polarisIosPageAction?.clear(id), wide.id);
      expect(await close.isVisible()).toBe(false);
      expect(await draft.inputValue()).toBe('An unsaved draft');

      await page.evaluate(() => (window as any).__nativeTabs.closeLocked(true));
      const locked = await request(restored.id);
      expect(locked.items[0].disabled).toBe(true);
      expect(await present(locked.id)).toBe(true);
      await perform(locked.id);
      await page.keyboard.press('Escape');
      expect(await page.evaluate(() => (window as any).__sheetBack())).toBe(true);
      expect(await compact.count()).toBe(0);
      expect(await draft.inputValue()).toBe('An unsaved draft');

      await page.evaluate(() => {
        document.documentElement.dir = 'rtl';
        (window as any).__nativeTabs.closeLocked(false);
      });
      const rtl = await request(locked.id, true);
      expect(rtl.rtl).toBe(true);
      expect(rtl.items[0].disabled).toBe(false);
      expect(await present(rtl.id)).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.unavailable());
      await close.waitFor();
      expect(await close.evaluate(button => button.getClientRects().length)).toBe(1);
      expect(await present(rtl.id)).toBeUndefined();
      await close.click();
      await compact.waitFor();
      expect(await close.isVisible()).toBe(false);
      await compact.locator('.m-sheet-close').click();
      await close.waitFor();
    } finally { await page.close(); }
  });
  it.each(['light', 'dark'] as const)('shows one compact primary action and a detail affordance in %s', async (colorScheme) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 }, colorScheme });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&pending-actions');
      await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, colorScheme);
      const pending = page.locator('.m-pending');
      const detail = pending.locator('button.m-pending-text');
      const primary = pending.locator('.m-pending-primary');
      const reset = pending.locator('.m-pending-reset');
      await primary.waitFor({ timeout: 5_000 });
      expect(await primary.count()).toBe(1);
      expect(await primary.textContent()).toBe('Save');
      expect(await reset.textContent()).toBe('Reset');
      expect(await detail.locator('.m-pending-caret').getAttribute('aria-hidden')).toBe('true');
      const appearance = await pending.evaluate((el) => {
        const primary = el.querySelector('.m-pending-primary')!;
        const reset = el.querySelector('.m-pending-reset')!;
        const caption = el.querySelector('.m-pending-text')!;
        return {
          surface: getComputedStyle(el).backgroundColor,
          primary: getComputedStyle(primary, '::before').backgroundColor,
          secondary: getComputedStyle(reset, '::before').backgroundColor,
          primaryHeight: primary.getBoundingClientRect().height,
          secondaryHeight: reset.getBoundingClientRect().height,
          captionBottom: caption.getBoundingClientRect().bottom,
          actionTop: primary.getBoundingClientRect().top,
        };
      });
      expect(appearance.surface).toBe(colorScheme === 'light' ? 'rgb(255, 255, 255)' : 'rgb(38, 53, 71)');
      expect(appearance.primary).not.toBe('rgba(0, 0, 0, 0)');
      expect(appearance.secondary).toBe('rgba(0, 0, 0, 0)');
      expect(appearance.primaryHeight).toBe(appearance.secondaryHeight);
      expect(appearance.primaryHeight).toBeGreaterThanOrEqual(44);
      expect(appearance.captionBottom).toBeGreaterThan(appearance.actionTop);
      await detail.click();
      expect(await page.getByRole('dialog').getByText('Staged fixture change').isVisible()).toBe(true);
    } finally { await page.close(); }
  });

  it('keeps the Android pending details below the backdrop without losing the footer', async () => {
    const page = await browser.newPage({ viewport: { width: 844, height: 390 }, hasTouch: true });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pending-actions&long-pending');
      await page.locator('.m-pending-text').click();
      const dialog = page.locator('.m-pending [data-compact][role="dialog"]');
      const panel = dialog.locator('.m-form-panel');
      await panel.waitFor();
      const paint = await panel.evaluate(el => {
        const rect = el.getBoundingClientRect();
        const body = el.querySelector('.m-form-body')!;
        return { top: rect.top, bottom: rect.bottom, scrollable: body.scrollHeight > body.clientHeight };
      });
      expect(paint.top).toBeGreaterThanOrEqual(60);
      expect(paint.bottom).toBeCloseTo(390, 0);
      expect(paint.scrollable).toBe(true);
      const footerClose = dialog.locator('.m-form-foot button');
      await footerClose.click();
      await dialog.waitFor({ state: 'detached' });
      await expect.poll(() => page.locator('.m-pending-text').evaluate(button => button === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  });
  it('only drops the redundant pending detail footer after UIKit presents Close', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&pending-actions');
      const trigger = page.locator('.m-pending-text');
      await trigger.click();
      const dialog = page.getByRole('dialog');
      const close = dialog.locator('.m-sheet-close');
      const footer = dialog.locator('.m-form-foot');
      expect(await close.isVisible()).toBe(true);
      expect(await footer.isVisible()).toBe(true);

      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        verticalBarSide: 'right', verticalBarLayout: {
          frame: { x: 310, y: 0, width: 80, height: 844 },
        },
      }));
      const action = await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction)
        .then(handle => handle.jsonValue());
      expect(action.items).toEqual([{ kind: 'close', label: 'Close', disabled: false }]);
      expect(await footer.isVisible()).toBe(true);
      expect(await page.evaluate(id => window.__polarisIosPageAction?.present(id), action.id)).toBe(true);
      expect(await close.isVisible()).toBe(false);
      expect(await footer.isVisible()).toBe(false);
      expect(await dialog.getByText('Staged fixture change').isVisible()).toBe(true);

      await page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'close'), action.id);
      await dialog.waitFor({ state: 'detached' });
      await trigger.click();
      const reopened = await page.waitForFunction(previous => {
        const next = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return next && next.id !== previous && next;
      }, action.id).then(handle => handle.jsonValue());
      expect(await page.evaluate(id => window.__polarisIosPageAction?.present(id), reopened.id)).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.unavailable());
      await close.waitFor();
      await footer.getByRole('button', { name: 'Close', exact: true }).click();
      await dialog.waitFor({ state: 'detached' });
    } finally { await page.close(); }
  });
  it('passes each localized Settings Back label and direction on a wide landscape pane', async () => {
    const page = await browser.newPage({ viewport: { width: 844, height: 460 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&localized-back');
      await page.locator('.m-nav').waitFor();
      await page.evaluate(() => {
        const tabs = (window as any).__nativeTabs;
        tabs.viewport(false, true, { width: 844, height: 460, keyboardVisibleBottom: 460, horizontalSizeClass: 'regular' });
        tabs.go('settings', 'update');
      });
      for (const [locale, label, rtl] of [
        ['en-US', 'Back', false], ['zh-CN', '返回', false], ['zh-TW', '返回', false],
        ['ru', 'Назад', false], ['fa', 'بازگشت', true],
      ] as const) {
        await page.evaluate(locale => (window as any).__nativeTabs.language(locale), locale);
        await page.waitForFunction(({ locale, label, rtl }) => {
          const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
          return document.documentElement.lang === locale && action?.items[0]?.kind === 'back' && action.items[0].label === label && action.rtl === rtl;
        }, { locale, label, rtl });
      }
      const id = await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1).pageAction.id);
      const back = page.locator('[data-back="settings"]');
      expect(await page.evaluate(id => window.__polarisIosPageAction?.present(id), id)).toBe(true);
      expect(await back.evaluate(button => button.getClientRects().length)).toBe(0);
      await page.evaluate(id => window.__polarisIosPageAction?.clear(id), id);
      expect(await back.evaluate(button => button.getClientRects().length)).toBe(1);
      await page.evaluate(id => {
        if (window.__polarisIosPageAction?.present(id)) window.__polarisIosPageAction.perform(id, 'back');
      }, id);
      await page.waitForFunction(() => document.querySelector('[data-active]')?.textContent === 'settings');
      expect(await page.locator('[data-ios-page-action-native]').count()).toBe(0);
    } finally { await page.close(); }
  });
  it('keeps node header actions in Web while leaving sheet closing to UIKit', async () => {
    const page = await browser.newPage({ viewport: { width: 740, height: 900 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&node-actions');
      const actions = page.locator('.mn-head-acts');
      const add = actions.locator('.mn-act.primary');
      const testAll = actions.locator('.mn-test-all');
      const menu = page.locator('.mn-sheet-layer');
      const close = menu.locator('.mn-sheet-close');
      await add.waitFor();
      const wide = { width: 844, height: 460, keyboardVisibleBottom: 460, horizontalSizeClass: 'regular' };
      await page.setViewportSize({ width: wide.width, height: wide.height });
      await page.evaluate(wide => (window as any).__nativeTabs.viewport(false, true, wide), wide);

      const requestClose = (after = '') => page.waitForFunction(after => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action && action.id !== after && action.items[0]?.kind === 'close' && action;
      }, after).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string, kind: 'close') => page.evaluate(({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind });
      for (const [locale, addLabel, rtl] of [
        ['zh-CN', '添加', false], ['zh-TW', '新增', false], ['ru', 'Добавить', false],
        ['fa', 'افزودن', true], ['en-US', 'Add', false],
      ] as const) {
        await page.evaluate(locale => (window as any).__nativeTabs.language(locale), locale);
        await expect.poll(() => add.getAttribute('aria-label')).toBe(addLabel);
        const rects = await Promise.all([testAll.boundingBox(), add.boundingBox()]);
        expect(rects.every(rect => rect && rect.width >= 44 && rect.height >= 44)).toBe(true);
        expect(rects[0]!.x > rects[1]!.x).toBe(rtl);
      }
      await add.click();
      const menuClose = await requestClose();
      expect(await present(menuClose.id)).toBe(true);
      await page.evaluate(wide => (window as any).__nativeTabs.viewport(false, true, {
        ...wide, reservedRegions: [{ kind: 'division', x: 415, y: 0, width: 14, height: wide.height }],
      }), wide);
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1)?.pageAction);
      expect(await close.evaluate(button => button.getClientRects().length)).toBe(1);
      expect(await present(menuClose.id)).toBe(false);
      await perform(menuClose.id, 'close');
      expect(await menu.isVisible()).toBe(true);

      await page.setViewportSize({ width: 522, height: 390 });
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        width: 522, height: 390, keyboardVisibleBottom: 390, horizontalSizeClass: 'regular',
      }));
      expect(await menu.locator('.mn-sheet').evaluate(sheet =>
        Math.abs(sheet.getBoundingClientRect().bottom - sheet.parentElement!.getBoundingClientRect().bottom),
      )).toBeLessThanOrEqual(1);
      await menu.getByRole('button', { name: 'Add Proxy Node' }).click();
      const form = page.getByRole('dialog', { name: 'Add Node' });
      await form.waitFor();
      expect(await form.locator('button[data-ios-page-action="close"]').evaluate(button => button.getClientRects().length)).toBe(1);
      await page.setViewportSize({ width: wide.width, height: wide.height });
      await page.evaluate(wide => (window as any).__nativeTabs.viewport(false, true, wide), wide);
      const formClose = await requestClose(menuClose.id);
      expect(await present(menuClose.id)).toBe(false);
      expect(await present(formClose.id)).toBe(true);
      const draft = form.locator('#mnf-name');
      await draft.fill('Unsaved test node');
      await perform(formClose.id, 'close');
      const confirm = page.getByRole('dialog', { name: 'Discard changes?' });
      await confirm.waitFor();
      expect(await present(formClose.id)).toBe(false);
      expect(await draft.inputValue()).toBe('Unsaved test node');
      await confirm.getByRole('button', { name: 'Discard', exact: true }).click();
      await form.waitFor({ state: 'detached' });
      expect(await add.isVisible()).toBe(true);
      expect(await testAll.isVisible()).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.unavailable());
      await actions.waitFor();
      const webAdd = actions.getByRole('button', { name: 'Add', exact: true });
      await webAdd.click();
      await close.waitFor();
      await page.keyboard.press('Escape');
      await menu.waitFor({ state: 'detached' });
      await expect.poll(() => webAdd.evaluate(button => button === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  });
  it('hands over routing actions and opens network profiles from the dedicated tab', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&rule-actions&scene-rows', { waitUntil: 'domcontentloaded' });
      const actions = page.locator('.mr-acts[data-ios-page-actions]');
      await actions.waitFor();
      await page.evaluate(async () => {
        const tabs = (window as any).__nativeTabs;
        await tabs.language('en-US');
        tabs.viewport(false, true, { verticalBarSide: 'left', verticalBarLayout: { frame: { x: 0, y: 64, width: 80, height: 780 } } });
      });
      const request = (after = '', first = 'add', count?: number) => page.waitForFunction(({ after, first, count }) => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action && action.id !== after && action.items[0]?.kind === first &&
          (count === undefined || action.items.length === count) && action;
      }, { after, first, count }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string, kind: 'add' | 'more' | 'close' | 'back') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      const traffic = await request('', 'add', 1);
      expect(await actions.locator('button').evaluateAll(buttons => buttons.map(button => button.dataset.iosPageAction))).toEqual(['add']);
      expect(await present(traffic.id)).toBe(true);
      expect(await actions.evaluate(slot => slot.getClientRects().length)).toBe(0);
      await perform(traffic.id, 'add');
      const form = page.getByRole('dialog', { name: 'New Rule' });
      await form.getByText('Traffic Routing', { exact: true }).waitFor();
      const formClose = await request(traffic.id, 'close');
      expect(await present(formClose.id)).toBe(true);
      await perform(formClose.id, 'close');
      await form.waitFor({ state: 'detached' });

      const afterForm = await request(formClose.id);
      expect(await present(afterForm.id)).toBe(true);
      const dnsTab = page.getByRole('tab', { name: /^DNS\b/ });
      const networksTab = page.getByRole('tab', { name: 'Networks 12', exact: true });
      const appsTab = page.getByRole('tab', { name: /^Apps\b/ });
      expect(await networksTab.evaluate(tab => tab.previousElementSibling?.querySelector('span')?.textContent)).toBe('DNS');
      expect(await appsTab.evaluate(tab => tab.previousElementSibling?.querySelector('span')?.textContent)).toBe('Networks');
      await dnsTab.click();
      const dns = await request(afterForm.id, 'add', 2);
      expect(await actions.isVisible()).toBe(true);
      expect(await present(afterForm.id)).toBe(false);
      expect(await present(dns.id)).toBe(true);
      await perform(dns.id, 'more');
      const dnsMenu = page.getByRole('dialog').filter({ has: page.getByRole('button', { name: 'DNS Servers' }) });
      const dnsServers = dnsMenu.getByRole('button', { name: 'DNS Servers' });
      await dnsServers.waitFor();
      await dnsMenu.getByRole('button', { name: 'Server Groups' }).waitFor();
      expect(await dnsMenu.getByRole('button', { name: 'Networks' }).count()).toBe(0);
      const dnsMenuClose = await request(dns.id, 'close');
      expect(await present(dnsMenuClose.id)).toBe(true);
      await expect.poll(() => dnsServers.evaluate(button => button === document.activeElement)).toBe(true);
      await page.keyboard.press('Tab');
      expect(await dnsMenu.evaluate(sheet => sheet.contains(document.activeElement))).toBe(true);
      expect(await page.evaluate(() => (window as any).__sheetBack())).toBe(true);
      await dnsMenu.waitFor({ state: 'detached' });
      const afterDnsMenu = await request(dnsMenuClose.id);
      expect(await present(afterDnsMenu.id)).toBe(true);
      await perform(afterDnsMenu.id, 'add');
      await form.getByText('DNS Resolution', { exact: true }).waitFor();
      const dnsClose = await request(afterDnsMenu.id, 'close');
      expect(await present(dnsClose.id)).toBe(true);
      await perform(dnsClose.id, 'close');
      await form.waitFor({ state: 'detached' });

      const afterDnsForm = await request(dnsClose.id);
      expect(await present(afterDnsForm.id)).toBe(true);
      await page.getByRole('tab', { name: 'Traffic' }).click();
      await page.getByRole('tab', { name: 'DNS' }).click();
      await page.getByRole('tab', { name: 'Traffic' }).click();
      const trafficAgain = await request(afterDnsForm.id, 'add', 1);
      expect(await present(afterDnsForm.id)).toBe(false);
      await perform(afterDnsForm.id, 'add');
      expect(await form.count()).toBe(0);
      expect(await present(trafficAgain.id)).toBe(true);
      await perform(trafficAgain.id, 'add');
      await form.getByText('Traffic Routing', { exact: true }).waitFor();
      const trafficClose = await request(trafficAgain.id, 'close');
      expect(await present(trafficClose.id)).toBe(true);
      await perform(trafficClose.id, 'close');
      await form.waitFor({ state: 'detached' });
      const afterTrafficForm = await request(trafficClose.id);
      expect(await present(afterTrafficForm.id)).toBe(true);
      await page.getByRole('tab', { name: 'Apps' }).click();
      expect(await present(afterTrafficForm.id)).toBe(false);
      const appAdd = page.getByRole('button', { name: 'Add Custom App', exact: true });
      const master = actions.locator('#mr-app-master');
      const appForm = page.getByRole('dialog', { name: 'Add Custom App', exact: true });
      const apps = await request(afterTrafficForm.id, 'add', 1);
      expect(apps.items).toEqual([{ kind: 'add', label: 'Add Custom App', disabled: false }]);
      expect(await appAdd.count()).toBe(1);
      expect(await actions.getByRole('button', { name: 'Add Custom App', exact: true }).isVisible()).toBe(true);
      expect(await master.getAttribute('aria-checked')).toBe('false');
      await perform(afterTrafficForm.id, 'add');
      expect(await appForm.count()).toBe(0);
      expect(await present(apps.id)).toBe(true);
      expect(await appAdd.count()).toBe(0);
      expect(await master.isVisible()).toBe(true);
      await perform(apps.id, 'add');
      await appForm.waitFor();
      const appClose = await request(apps.id, 'close');
      expect(await present(appClose.id)).toBe(true);
      const help = appForm.locator('.m-info-trigger').first();
      const detail = page.locator('.m-info-layer');
      const formCloseButton = appForm.locator('button[data-ios-page-action="close"]');
      const duringHelp = await watchCoveredAction(formCloseButton, '.m-info-layer');
      await help.click();
      expect(await duringHelp.evaluate(probe => probe.frames)).toEqual([true, true]);
      const detailClose = await request(appClose.id, 'close');
      const detailButton = detail.locator('.m-sheet-close');
      expect(await detail.getByRole('button', { name: 'Close', exact: true }).count()).toBe(1);
      expect(await present(appClose.id)).toBe(false);
      expect(await present(detailClose.id)).toBe(true);
      expect(await detail.getByRole('button', { name: 'Close', exact: true }).count()).toBe(0);
      await perform(appClose.id, 'close');
      expect(await detail.isVisible()).toBe(true);
      expect(await appForm.isVisible()).toBe(true);
      await perform(detailClose.id, 'close');
      await detail.waitFor({ state: 'detached' });
      expect(await help.evaluate(button => button === document.activeElement)).toBe(true);
      const recoveredForm = await request(detailClose.id, 'close');
      expect(await present(recoveredForm.id)).toBe(true);
      await page.evaluate(id => window.__polarisIosPageAction?.clear(id), appClose.id);
      expect(await formCloseButton.isVisible()).toBe(false);
      await perform(recoveredForm.id, 'close');
      await appForm.waitFor({ state: 'detached' });
      expect(await master.getAttribute('aria-checked')).toBe('false');

      const portrait = { width: 740, height: 900, keyboardVisibleBottom: 900, horizontalSizeClass: 'regular' };
      await page.setViewportSize({ width: portrait.width, height: portrait.height });
      await page.evaluate(portrait => (window as any).__nativeTabs.viewport(false, true, portrait), portrait);
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1)?.pageAction);
      expect(await present(apps.id)).toBe(false);
      await perform(apps.id, 'add');
      expect(await appForm.count()).toBe(0);
      await appAdd.click();
      await help.click();
      await detailButton.click();
      await detail.waitFor({ state: 'detached' });
      expect(await help.evaluate(button => button === document.activeElement)).toBe(true);
      await appForm.getByRole('button', { name: 'Close', exact: true }).click();
      await appForm.waitFor({ state: 'detached' });
      await page.setViewportSize({ width: 390, height: 844 });
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        verticalBarSide: 'left', verticalBarLayout: { frame: { x: 0, y: 64, width: 80, height: 780 } },
      }));
      await page.getByRole('tab', { name: 'DNS' }).click();
      const afterApps = await request(afterDnsForm.id, 'add', 2);
      expect(await present(afterApps.id)).toBe(true);

      let previous = afterApps.id;
      for (const [detail, heading, formName] of [
        ['dns-servers', 'DNS Servers', 'Add DNS Server'],
        ['dns-groups', 'Server Groups', 'Add DNS Server Group'],
      ]) {
        await page.evaluate(detail => (window as any).__nativeTabs.go('rules', detail), detail);
        const head = page.locator('.mr-head[data-ios-page-layer]');
        const back = head.locator('[data-ios-page-action="back"]');
        const add = head.locator('[data-ios-page-action="add"]');
        const pageHeading = head.getByRole('heading', { name: heading, exact: true });
        await pageHeading.waitFor();
        const pair = await request(previous, 'back');
        expect(pair.items.map((item: { kind: string }) => item.kind)).toEqual(['back', 'add']);
        expect(await back.isVisible() && await add.isVisible()).toBe(true);
        expect(await present(pair.id)).toBe(true);
        expect(await back.isVisible() || await add.isVisible()).toBe(false);
        expect(await head.getByRole('heading', { name: heading, exact: true }).isVisible()).toBe(true);
        await perform(pair.id, 'add');
        const detailForm = page.getByRole('dialog', { name: formName, exact: true });
        await detailForm.waitFor();
        const close = await request(pair.id, 'close');
        if (detail === 'dns-servers') {
          const name = detailForm.locator('#mdsf-name');
          await name.fill('DNS draft');
          expect(await name.evaluate(el => el === document.activeElement)).toBe(true);
          await perform(pair.id, 'back');
          expect(await name.inputValue()).toBe('DNS draft');
        }
        expect(await present(close.id)).toBe(true);
        await perform(close.id, 'close');
        if (detail === 'dns-servers') {
          await page.getByRole('dialog', { name: 'Discard changes?' })
            .getByRole('button', { name: 'Discard', exact: true }).click();
        }
        await detailForm.waitFor({ state: 'detached' });
        const restored = await request(close.id, 'back');
        expect(await present(restored.id)).toBe(true);
        await perform(restored.id, 'back');
        await head.waitFor({ state: 'detached' });
        previous = restored.id;
      }

      await dnsTab.waitFor();
      expect(await dnsTab.getAttribute('aria-selected')).toBe('true');
      await networksTab.click();
      const scenesAdd = actions.getByRole('button', { name: 'New Profile', exact: true });
      const scenesForm = page.getByRole('dialog', { name: 'New Network Profile', exact: true });
      await page.getByText('Network Profiles', { exact: true }).first().waitFor();
      expect(await networksTab.getAttribute('aria-selected')).toBe('true');
      expect(await dnsTab.getAttribute('aria-selected')).toBe('false');
      expect(await page.locator('.m-shell').getAttribute('data-navigation')).toBe('native');
      expect(await page.locator('.mr-head[data-ios-page-layer]').count()).toBe(0);
      expect(await actions.locator('button').count()).toBe(1);
      const scenes = await request(previous, 'add', 1);
      expect(scenes.items).toEqual([{ kind: 'add', label: 'New Profile', disabled: false }]);
      expect(await scenesAdd.count()).toBe(1);
      expect(await present(scenes.id)).toBe(true);
      expect(await scenesAdd.count()).toBe(0);
      await page.getByText('Test network 12', { exact: true }).waitFor();
      const scroll = page.locator('.m-scroll');
      const scrollTop = await scroll.evaluate(el => {
        el.scrollTo({ top: 80, behavior: 'instant' });
        return el.scrollTop;
      });
      expect(scrollTop).toBeGreaterThan(0);
      await perform(scenes.id, 'add');
      await scenesForm.waitFor();
      const scenesClose = await request(scenes.id, 'close');
      expect(await present(scenesClose.id)).toBe(true);
      await perform(scenesClose.id, 'close');
      await scenesForm.waitFor({ state: 'detached' });
      const restoredScenes = await request(scenesClose.id, 'add', 1);
      expect(await present(restoredScenes.id)).toBe(true);
      expect(await networksTab.getAttribute('aria-selected')).toBe('true');
      expect(await scroll.evaluate(el => el.scrollTop)).toBe(scrollTop);

      await page.setViewportSize({ width: portrait.width, height: portrait.height });
      await page.evaluate(portrait => (window as any).__nativeTabs.viewport(false, true, portrait), portrait);
      await scenesAdd.waitFor();
      expect(await present(restoredScenes.id)).toBe(false);
      await scenesAdd.click();
      await scenesForm.getByRole('button', { name: 'Close', exact: true }).click();
      await scenesForm.waitFor({ state: 'detached' });
      await scenesAdd.waitFor();
      expect(await networksTab.getAttribute('aria-selected')).toBe('true');
      await dnsTab.click();
      await networksTab.click();
      expect(await networksTab.getAttribute('aria-selected')).toBe('true');
      await scenesAdd.waitFor();

      const editScene = page.getByRole('button', { name: 'Edit Test network 1', exact: true });
      await editScene.click();
      const editor = page.getByRole('dialog', { name: 'Edit Network Profile', exact: true });
      const save = editor.getByRole('button', { name: 'Save', exact: true });
      const closeEditor = editor.getByRole('button', { name: 'Close', exact: true });
      await save.focus();
      await page.keyboard.press('Tab');
      expect(await closeEditor.evaluate(button => document.activeElement === button)).toBe(true);
      await page.keyboard.press('Shift+Tab');
      expect(await save.evaluate(button => document.activeElement === button)).toBe(true);
      const sceneHelp = editor.locator('.m-info-trigger').first();
      await sceneHelp.click();
      const helpSheet = page.locator('.m-info-layer');
      await helpSheet.waitFor();
      await page.keyboard.press('Escape');
      await helpSheet.waitFor({ state: 'detached' });
      expect(await sceneHelp.evaluate(button => document.activeElement === button)).toBe(true);
      const name = editor.locator('#mnp-name');
      await name.fill('Unsaved scene draft');
      await page.keyboard.press('Escape');
      const discard = page.getByRole('dialog', { name: 'Discard changes?', exact: true });
      await discard.waitFor();
      await page.waitForFunction(() => document.activeElement?.textContent === 'Cancel' &&
        document.activeElement.closest('[role="dialog"]')?.getAttribute('aria-label') === 'Discard changes?');
      await page.keyboard.press('Escape');
      await discard.waitFor({ state: 'detached' });
      expect(await name.inputValue()).toBe('Unsaved scene draft');
      expect(await name.evaluate(input => document.activeElement === input)).toBe(true);
      expect(await page.evaluate(() => (window as any).__sheetBack())).toBe(true);
      await discard.getByRole('button', { name: 'Discard', exact: true }).click();
      await editor.waitFor({ state: 'detached' });
      expect(await editScene.evaluate(button => document.activeElement === button)).toBe(true);
    } finally { await page.close(); }
  }, 20_000);
  it('takes over both resource actions together and restores their original Web buttons outside the native layout', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&rule-actions');
      await page.locator('.mr-acts').waitFor();
      await page.evaluate(() => (window as any).__nativeTabs.language('en-US'));
      await page.getByRole('tab', { name: /^Resources\b/ }).click();
      const pair = page.locator('.rc-toolbar-actions');
      const catalog = pair.getByRole('button', { name: 'Resource Library', exact: true });
      const url = pair.getByRole('button', { name: 'URL Download', exact: true });
      const gear = page.locator('.rc-toolbar-quick button').first();
      await catalog.waitFor();
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.length >= 2);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction)).toBeUndefined();
      expect(await url.isVisible()).toBe(true);
      const fallbackHeight = await page.locator('.rc-toolbar').evaluate(el => el.getBoundingClientRect().height);

      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        verticalBarSide: 'left', verticalBarLayout: { frame: { x: 0, y: 64, width: 80, height: 780 } },
      }));
      const request = (kind: string, after?: string) => page.waitForFunction(({ kind, after }) => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action?.id !== after && action?.items[0]?.kind === kind && action;
      }, { kind, after }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string, kind: 'catalog' | 'url' | 'close') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      const actions = await request('url');
      expect(actions.items).toEqual([
        { kind: 'url', label: 'URL Download', disabled: false },
        { kind: 'catalog', label: 'Resource Library', disabled: false },
      ]);
      expect(await catalog.isVisible() && await url.isVisible()).toBe(true);
      expect(await present(actions.id)).toBe(true);
      expect(await pair.evaluate(el => el.getClientRects().length)).toBe(0);
      expect(await page.locator('.rc-toolbar').evaluate(el => el.getBoundingClientRect().height)).toBeLessThan(fallbackHeight);
      expect(await gear.isVisible()).toBe(true);

      let current = actions;
      for (const [kind, title] of [['catalog', 'Resource Library'], ['url', 'URL Download']] as const) {
        await perform(current.id, kind);
        const form = page.getByRole('dialog', { name: title, exact: true });
        await form.waitFor();
        expect(await pair.evaluate(el => el.getClientRects().length)).toBe(0);
        const close = await request('close', current.id);
        expect(await present(current.id)).toBe(false);
        expect(await present(close.id)).toBe(true);
        await perform(close.id, 'close');
        await form.waitFor({ state: 'detached' });
        current = await request('url', close.id);
        expect(await present(current.id)).toBe(true);
      }

      await page.setViewportSize({ width: 740, height: 800 });
      const staleAccepted = await page.evaluate(id => {
        // The pane is wider than tall after insets, but the unfolded window is portrait.
        (window as any).__nativeTabs.viewport(false, true, {
          width: 740, height: 700, keyboardVisibleBottom: 700, windowAspectRatio: 740 / 800,
          horizontalSizeClass: 'regular',
        });
        return window.__polarisIosPageAction?.present(id);
      }, current.id);
      expect(staleAccepted).toBe(false);
      await catalog.waitFor();
      expect(await url.isVisible()).toBe(true);
      await page.setViewportSize({ width: 844, height: 460 });
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        width: 844, height: 460, keyboardVisibleBottom: 460, horizontalSizeClass: 'regular',
      }));
      const rotated = await request('url', current.id);
      expect(await present(rotated.id)).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.unavailable());
      await catalog.waitFor();
      await url.click();
      const fallback = page.getByRole('dialog', { name: 'URL Download', exact: true });
      await fallback.getByRole('button', { name: 'Close', exact: true }).click();
      await fallback.waitFor({ state: 'detached' });
      await gear.click();
      await page.getByText('settings/update', { exact: true }).waitFor();
    } finally { await page.close(); }
  }, 20_000);
  it('takes over the complete log pager and releases old actions on page, detail, and layout changes', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&connection-actions');
      const pager = page.locator('[data-ios-page-action-part="logs"]');
      const more = page.getByRole('button', { name: 'Connection actions' });
      const status = page.locator('section [aria-live="polite"]');
      const go = (segment: string) => page.getByRole('button', { name: segment, exact: true }).click();
      const side = (height: number) => page.evaluate(height => (window as any).__nativeTabs.viewport(false, true, {
        verticalBarSide: 'right', verticalBarLayout: { frame: { x: 310, y: 64, width: 80, height } },
      }), height);
      const request = (kinds: string, after?: string) => page.waitForFunction(({ kinds, after }) => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action && action.id !== after && action.items.map((item: { kind: string }) => item.kind).join(',') === kinds && action;
      }, { kinds, after }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string, kind: 'more' | 'next' | 'previous' | 'collapse') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      await go('Logs');
      await side(143);
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.length >= 2);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction)).toBeUndefined();
      expect(await pager.isVisible() && await more.isVisible()).toBe(true);
      await side(780);
      const first = await request('more,next,previous');
      expect(first.items).toEqual([
        { kind: 'more', label: 'Connection actions', disabled: false },
        { kind: 'next', label: 'Next page', disabled: false, value: 'Page 1 of 3' },
        { kind: 'previous', label: 'Previous page', disabled: true, value: 'Page 1 of 3' },
      ]);
      expect(await present(first.id)).toBe(true);
      expect(await more.count() + await pager.evaluate(el => el.getClientRects().length)).toBe(0);
      expect(await status.textContent()).toBe('Page 1 of 3');
      await perform(first.id, 'previous');
      expect(await status.textContent()).toBe('Page 1 of 3');
      await perform(first.id, 'next');
      const second = await request('more,next,previous', first.id);
      expect(second.items.slice(1).map((item: { disabled: boolean; value: string }) => [item.disabled, item.value]))
        .toEqual([[false, 'Page 2 of 3'], [false, 'Page 2 of 3']]);
      expect(await present(first.id)).toBe(false);
      expect(await present(second.id)).toBe(true);
      await page.evaluate(id => window.__polarisIosPageAction?.clear(id), first.id);
      expect(await pager.isVisible()).toBe(false);
      await perform(first.id, 'next');
      expect(await status.textContent()).toBe('Page 2 of 3');
      await perform(second.id, 'next');
      const third = await request('more,next,previous', second.id);
      expect(third.items[1]).toMatchObject({ disabled: true, value: 'Page 3 of 3' });
      expect(await present(third.id)).toBe(true);
      await go('Show one page');
      const single = await request('more', third.id);
      expect(await present(third.id)).toBe(false);
      expect(await present(single.id)).toBe(true);
      await go('Ended connections');
      expect(await present(single.id)).toBe(true);
      expect(await more.isVisible()).toBe(false);
      await perform(single.id, 'more');
      const menu = page.getByRole('dialog', { name: 'Connections menu' });
      await menu.waitFor();
      await page.evaluate(() => (window as any).__sheetBack());
      await menu.waitFor({ state: 'detached' });

      await go('Expand A');
      const detailA = await request('collapse');
      expect(await present(detailA.id)).toBe(true);
      await go('Expand B');
      const detailB = await request('collapse', detailA.id);
      expect(await present(detailB.id)).toBe(true);
      await perform(detailA.id, 'collapse');
      expect(await page.getByText('Detail B').isVisible()).toBe(true);
      await perform(detailB.id, 'collapse');
      await page.getByText('Detail B').waitFor({ state: 'detached' });
      expect(await page.locator('body').getAttribute('data-disconnected')).toBeNull();

      await go('Active connections');
      await go('Expand A');
      const active = await request('collapse', detailB.id);
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        width: 740, height: 700, keyboardVisibleBottom: 700, windowAspectRatio: 740 / 800, horizontalSizeClass: 'regular',
      }));
      expect(await present(active.id)).toBe(false);
      await go('Collapse detail');
      await page.getByText('Detail A').waitFor({ state: 'detached' });
      await more.waitFor();
    } finally { await page.close(); }
  }, 20_000);
  it('hands the existing routes and safe content to one native tab owner and restores Web on loss', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.emulateMedia({ colorScheme: 'light' });
      await page.goto(origin + '/__sheet-focus?native-tabs&theme-hydration');
      const web = page.locator('.m-nav');
      const active = page.locator('[data-active]');
      const pending = page.getByRole('button', { name: 'Apply pending changes' });
      await web.waitFor();
      expect(await web.locator('button').count()).toBe(5);
      await page.evaluate(async () => {
        (window as any).__nativeTabs.viewport(false, false);
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls)).toEqual([]);
      const presentation = (visible: boolean, selected: string): Promise<unknown> => page.waitForFunction(
        ({ visible, selected }) => {
          const state = (window as any).__nativeTabs.calls.at(-1);
          return state?.visible === visible && state?.selected === selected;
        }, { visible, selected });
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      expect(await page.locator('html').getAttribute('data-theme')).toBe('dark');
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls)).toEqual([]);
      await page.evaluate(() => (window as any).__nativeTabs.theme('system'));
      await presentation(true, 'home');
      const acquire = await page.evaluate(() => (window as any).__nativeTabs.calls);
      const documentId = await page.evaluate(() => window.__polarisIosViewport?.documentId);
      expect(acquire).toHaveLength(2);
      expect(documentId).toEqual(expect.any(String));
      expect(acquire[0]).toMatchObject({ documentId, selected: 'home', visible: false, webButtons: 5, uiTheme: 'system' });
      expect(acquire[1]).toMatchObject({
        documentId, selected: 'home', visible: true, webButtons: 0,
        items: ['home', 'nodes', 'rules', 'connections', 'settings'].map(id => ({ id, title: expect.any(String) })),
      });
      const checkTheme = async (uiTheme: string, webTheme: string) => {
        await page.waitForFunction(({ uiTheme, webTheme }) =>
          document.documentElement.dataset.theme === webTheme &&
          (window as any).__nativeTabs.calls.at(-1)?.uiTheme === uiTheme, { uiTheme, webTheme });
        const colors = await page.evaluate(() => ({
          page: getComputedStyle(document.body).backgroundColor,
          native: document.querySelector<HTMLMetaElement>('meta[name="theme-color"]')?.content,
        }));
        expect(colors.native).toBe(colors.page);
      };
      await checkTheme('system', 'light');
      await page.evaluate(() => (window as any).__nativeTabs.theme('dark'));
      await checkTheme('dark', 'dark');
      await page.evaluate(() => (window as any).__nativeTabs.theme('system'));
      await checkTheme('system', 'light');
      await page.emulateMedia({ colorScheme: 'dark' });
      await checkTheme('system', 'dark');
      await page.evaluate(() => (window as any).__nativeTabs.theme('light'));
      await checkTheme('light', 'light');
      expect(await page.locator('.m-shell').getAttribute('data-navigation')).toBe('native');
      expect(await pending.isVisible()).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.intent('nodes'));
      await presentation(true, 'nodes');
      expect(await active.textContent()).toBe('nodes');
      await page.locator('.m-scroll').evaluate(el => el.scrollTo({ top: 500, behavior: 'instant' }));
      expect(await page.locator('.m-scroll').evaluate(el => el.scrollTop)).toBeGreaterThan(0);
      await page.evaluate(() => (window as any).__nativeTabs.intent('nodes'));
      await page.waitForFunction(() => document.querySelector('.m-scroll')!.scrollTop === 0);
      expect(await page.evaluate(() => (window as any).__nativeTabs.go('settings', 'update'))).toBe(true);
      await presentation(false, 'settings');
      await checkTheme('light', 'light');
      expect(await active.textContent()).toBe('settings/update');
      await page.getByRole('button', { name: 'Back from detail' }).click();
      await presentation(true, 'settings');
      await page.evaluate(() => {
        document.documentElement.dataset.iosVerticalBarSide = 'left';
        document.documentElement.dataset.mobileNavigationRail = 'left';
        document.documentElement.dataset.iosNativeBar = '';
        (window as any).__nativeTabs.go('settings', 'update');
      });
      await page.waitForFunction(() => document.querySelector('[data-active]')?.textContent === 'settings/update');
      expect(await page.locator('.m-shell').getAttribute('data-rail-detail')).toBeNull();
      expect(await page.locator('.m-shell').evaluate(el => getComputedStyle(el).gridTemplateColumns)).toBe('390px');
      expect(await web.count()).toBe(0);
      await page.getByRole('button', { name: 'Back from detail' }).click();
      await page.getByRole('button', { name: 'Open tab-blocking form' }).click();
      await presentation(false, 'settings');
      const painted = async (expectedDark = false) => {
        await page.waitForFunction(expectedDark => {
          const snapshot = (window as any).__nativeTabs.calls.at(-1);
          const footer = snapshot?.sheetBackdrop?.footer;
          return footer && (expectedDark ? footer.color < 0x555555 : footer.color > 0xaaaaaa);
        }, expectedDark);
        const paint = await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1).sheetBackdrop);
        expect(paint.footer.left).toBe(0);
        expect(paint.footer.right).toBe(1);
        expect(paint.dimmed).not.toBe(paint.footer.color);
        await checkTheme(expectedDark ? 'dark' : 'light', expectedDark ? 'dark' : 'light');
      };
      await painted();
      await page.evaluate(() => (window as any).__nativeTabs.theme('dark'));
      await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
      await painted(true);
      await page.evaluate(() => (window as any).__nativeTabs.intent('home'));
      expect(await active.textContent()).toBe('settings');
      await page.locator('.m-form-panel').getByRole('button', { name: 'Close native tabs form' }).click();
      await presentation(true, 'settings');
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1).sheetBackdrop)).toBeUndefined();
      await checkTheme('dark', 'dark');
      await page.evaluate(() => (window as any).__nativeTabs.viewport(true));
      await presentation(false, 'settings');
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      await presentation(true, 'settings');
      await page.getByRole('button', { name: 'Lock fixture' }).click();
      await presentation(false, 'settings');
      await page.evaluate(() => (window as any).__nativeTabs.intent('home'));
      expect(await active.textContent()).toBe('settings');
      await page.getByRole('button', { name: 'Unlock fixture' }).click();
      await presentation(true, 'settings');
      await page.evaluate(() => (window as any).__nativeTabs.language());
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.items[0].title === '首页');
      await page.evaluate(() => (window as any).__nativeTabs.unavailable());
      await web.waitFor();
      expect(await web.locator('[aria-current="page"]').innerText()).toBe('设置');
      expect(await web.locator('button').count()).toBe(5);
      await page.evaluate(() => (window as any).__nativeTabs.theme('system'));
      await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
      await web.getByRole('button', { name: '首页' }).click();
      expect(await active.textContent()).toBe('home');
    } finally { await page.close(); }
  }, 30_000);
  it.each([{ width: 920, height: 412, inset: 24 }, { width: 390, height: 780, inset: 48 }])(
    'keeps the Android dropdown scrollport above a $inset px system navigation strip',
    async ({ width, height, inset }) => {
      const page = await browser.newPage({ viewport: { width, height }, hasTouch: true });
      try {
        await page.goto(origin + '/__sheet-focus');
        await page.evaluate(({ inset, width }) => {
          const root = document.documentElement;
          root.dataset.mobileOs = 'android';
          root.dataset.theme = width < 400 ? 'dark' : 'light';
          root.dir = width < 400 ? 'rtl' : 'ltr';
          root.style.setProperty('--safe-b', `${inset}px`);
        }, { inset, width });
        await page.getByRole('combobox', { name: 'Simple choice' }).click();
        const panel = page.locator('.m-select-panel');
        const geometry = await panel.evaluate((sheet, inset) => {
          const rect = sheet.getBoundingClientRect();
          const options = [...sheet.querySelectorAll('button[role="option"]')];
          const midpoint = rect.left + rect.width / 2;
          // At an intermediate scroll position this point crosses an option,
          // unless the system navigation strip is outside the scrollport.
          const y = rect.bottom - inset / 2;
          const option = options[10]!;
          sheet.scrollTop += option.getBoundingClientRect().top + option.getBoundingClientRect().height / 2 - y;
          const hit = document.elementFromPoint(midpoint, y);
          const hitsOptionInStrip = Boolean(hit?.closest('button[role="option"]'));
          sheet.scrollTop = sheet.scrollHeight;
          return { hitsOptionInStrip, bottom: rect.bottom, lastBottom: options[options.length - 1]!.getBoundingClientRect().bottom };
        }, inset);
        expect(geometry.bottom).toBeCloseTo(height, 0);
        expect(geometry.hitsOptionInStrip).toBe(false);
        expect(geometry.lastBottom).toBeLessThanOrEqual(height - inset);
      } finally { await page.close(); }
    },
  );
  it('protects the Android node action menu without adding room above the keyboard', async () => {
    const page = await browser.newPage({ viewport: { width: 920, height: 320 }, hasTouch: true });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&node-actions');
      await page.evaluate(() => document.documentElement.style.setProperty('--safe-b', '24px'));
      await page.locator('.mn-head-acts .mn-act.primary').click();
      const panel = page.locator('.mn-sheet');
      const option = panel.getByRole('button', { name: 'Add Proxy Node' });
      await expect.poll(() => panel.evaluate(sheet => parseFloat(getComputedStyle(sheet).borderBottomWidth))).toBe(24);
      const lastInBounds = await panel.evaluate(sheet => {
        sheet.scrollTop = sheet.scrollHeight;
        const buttons = sheet.querySelectorAll('.mn-sheet-body button');
        const last = buttons[buttons.length - 1];
        return last !== undefined && last.getBoundingClientRect().bottom <= sheet.getBoundingClientRect().bottom - 24;
      });
      expect(lastInBounds).toBe(true);
      await page.evaluate(() => document.documentElement.style.setProperty('--m-vv-occluded-bottom', '160px'));
      await expect.poll(() => panel.evaluate(sheet => parseFloat(getComputedStyle(sheet).borderBottomWidth))).toBe(0);
      await option.click();
      expect(await page.getByRole('dialog', { name: 'Add Node' }).isVisible()).toBe(true);
    } finally { await page.close(); }
  });
  it('keeps the dark canvas while a dropdown backdrop is in flight and the viewport rotates', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&delayed-backdrop');
      const trigger = page.getByRole('combobox', { name: 'Theme test choice' });
      await trigger.waitFor();
      await page.evaluate(() => {
        (window as any).__nativeTabs.theme('dark');
        (window as any).__nativeTabs.viewport(false);
      });
      await page.waitForFunction(() => {
        const state = (window as any).__nativeTabs.calls.at(-1);
        return state?.visible && state.uiTheme === 'dark';
      });
      const canvas = () => page.locator('meta[name="theme-color"]').getAttribute('content');
      const settled = await canvas();
      expect(settled).toMatch(/^rgb/);
      await page.evaluate(() => (window as any).__nativeTabs.holdBackdrop());
      await trigger.click();
      await page.waitForFunction(() => {
        const state = (window as any).__nativeTabs.calls.at(-1);
        return state?.sheetBackdrop && !state.visible && state.uiTheme === 'dark';
      });
      await page.setViewportSize({ width: 844, height: 390 });
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, { width: 844, height: 390, keyboardVisibleBottom: 390 }));
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      expect(await canvas()).toBe(settled);
      expect(await page.locator('.m-select-panel').isVisible()).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.releaseBackdrop());
      await page.waitForFunction(() => {
        const state = (window as any).__nativeTabs.calls.at(-1);
        const footer = state?.sheetBackdrop?.footer;
        return state?.uiTheme === 'dark' && footer?.left > 0 && footer.right < 1;
      });
      await page.keyboard.press('Escape');
      await page.waitForFunction(() => {
        const state = (window as any).__nativeTabs.calls.at(-1);
        return state?.visible && state.uiTheme === 'dark' && !state.sheetBackdrop;
      });
      expect(await canvas()).toBe(settled);
      await page.evaluate(() => (window as any).__nativeTabs.unmount());
      await page.waitForFunction(() => {
        const state = (window as any).__nativeTabs.calls.at(-1);
        return !state?.visible && state?.uiTheme === 'dark' && !state.sheetBackdrop;
      });
    } finally { await page.close(); }
  }, 20_000);

  it('extends a landscape sheet only across its own width, above a separate full-window dimmed canvas', async () => {
    const page = await browser.newPage({ viewport: { width: 844, height: 390 } });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs');
      await page.getByRole('button', { name: 'Open tab-blocking form' }).waitFor();
      await page.evaluate(() => {
        (window as any).__nativeTabs.viewport(false, true, { width: 844, height: 390, keyboardVisibleBottom: 390 });
      });
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.visible === true);
      await page.getByRole('button', { name: 'Open tab-blocking form' }).click();
      const footerReady = () => page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.sheetBackdrop?.footer);
      await footerReady();
      const metrics = () => page.evaluate(() => {
        const { sheetBackdrop, visible } = (window as any).__nativeTabs.calls.at(-1);
        const { left, right } = document.querySelector('.m-form-panel')!.getBoundingClientRect();
        const canvas = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]')?.content;
        return { visible, sheetBackdrop, left: left / innerWidth, right: right / innerWidth,
          canvas, page: getComputedStyle(document.body).backgroundColor };
      });
      let actual = await metrics();
      expect(actual.visible).toBe(false);
      expect(actual.canvas).toBe(actual.page);
      expect(actual.sheetBackdrop.footer.color).not.toBe(actual.sheetBackdrop.dimmed);
      expect(actual.sheetBackdrop.footer.left).toBeGreaterThan(0);
      expect(actual.sheetBackdrop.footer.right).toBeLessThan(1);
      expect(actual.sheetBackdrop.footer.left).toBeCloseTo(actual.left, 3);
      expect(actual.sheetBackdrop.footer.right).toBeCloseTo(actual.right, 3);

      // Simulate the visual viewport lifting the card above the screen bottom.
      await page.locator('.m-form-panel').evaluate(panel => {
        (panel as HTMLElement).style.translate = '0 -24px';
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      });
      await page.waitForFunction(() => {
        const { sheetBackdrop } = (window as any).__nativeTabs.calls.at(-1);
        return sheetBackdrop && !sheetBackdrop.footer;
      });
      await page.locator('.m-form-panel').evaluate(panel => {
        (panel as HTMLElement).style.removeProperty('translate');
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      });
      await footerReady();

      await page.setViewportSize({ width: 390, height: 844 });
      await page.evaluate(() => {
        document.documentElement.dir = 'rtl';
        (window as any).__nativeTabs.viewport(false);
      });
      await page.waitForFunction(() => {
        const footer = (window as any).__nativeTabs.calls.at(-1)?.sheetBackdrop?.footer;
        return footer?.left === 0 && footer.right === 1;
      });
      actual = await metrics();
      expect(actual.sheetBackdrop.footer.left).toBe(0);
      expect(actual.sheetBackdrop.footer.right).toBe(1);
      await page.getByRole('button', { name: 'Close native tabs form' }).click();
      await page.waitForFunction(() => {
        const state = (window as any).__nativeTabs.calls.at(-1);
        return state?.visible && !state.sheetBackdrop;
      });
    } finally { await page.close(); }
  }, 20_000);

  it('leaves unsupported iOS on Web tabs and releases the native bar on unmount', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&unsupported');
      await page.locator('.m-nav').waitFor();
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.length === 1);
      const previousDocumentId = await page.evaluate(() => (window as any).__nativeTabs.calls[0].documentId);
      expect(await page.locator('.m-nav button').count()).toBe(5);
      await page.goto(origin + '/__sheet-focus?native-tabs');
      await page.locator('.m-nav').waitFor();
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.visible === true);
      const documentId = await page.evaluate(() => (window as any).__nativeTabs.calls[0].documentId);
      expect(documentId).not.toBe(previousDocumentId);
      await page.evaluate(() => (window as any).__nativeTabs.unmount());
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.visible === false);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1).documentId)).toBe(documentId);
      expect(await page.locator('.m-shell').count()).toBe(0);
    } finally { await page.close(); }
  });
  it('keeps Web tabs hidden until UIKit acknowledges release after a transport failure', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs');
      const web = page.locator('.m-nav button');
      await web.first().waitFor();
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.visible === true);
      await page.evaluate(() => {
        const tabs = (window as any).__nativeTabs;
        tabs.failNext(2);
        tabs.intent('nodes');
      });
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.length === 4);
      const failed = await page.evaluate(() => (window as any).__nativeTabs.calls.slice(2));
      expect(failed.map(({ visible, webButtons }: { visible: boolean; webButtons: number }) => [visible, webButtons]))
        .toEqual([[true, 0], [false, 0]]);
      await page.evaluate(async () => {
        (window as any).__nativeTabs.intent('home');
        const log = document.createElement('p');
        log.textContent = 'Unrelated live update';
        document.querySelector('.m-scroll')!.append(log);
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      });
      expect(await page.locator('[data-active]').textContent()).toBe('nodes');
      expect(await web.count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.length)).toBe(4);
      await page.evaluate(() => (window as any).__nativeTabs.go('rules'));
      await web.first().waitFor();
      expect(await web.count()).toBe(5);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)))
        .toMatchObject({ selected: 'rules', visible: false, webButtons: 0 });
      expect(await page.locator('.m-nav [aria-current="page"]').innerText()).toBe('Routing');
    } finally { await page.close(); }
  });
  it('simple selector reveals current row, traps Tab, and close paths restore its trigger', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } }); await page.goto(origin + '/__sheet-focus');
    const trigger = page.getByRole('combobox', { name: 'Simple choice' });
    for (const close of ['Escape', 'x', 'select', 'back']) {
      await trigger.click(); const panel = page.locator('.m-select-panel');
      await page.waitForFunction(() => document.activeElement?.getAttribute('aria-selected') === 'true');
      expect(await panel.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
      for (let index = 0; index < 45; index++) { await page.keyboard.press('Tab'); expect(await panel.evaluate(el => el.contains(document.activeElement))).toBe(true); }
      await panel.evaluate(el => { el.scrollTop = el.scrollHeight; }); expect(await panel.locator('.m-sheet-close').isVisible()).toBe(true);
      if (close === 'x') await panel.locator('.m-sheet-close').click();
      else if (close === 'select') await panel.locator('[aria-selected="true"]').click();
      else if (close === 'back') await page.evaluate(() => (window as any).__sheetBack());
      else await page.keyboard.press('Escape');
      await panel.waitFor({ state: 'detached' }); expect(await trigger.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await page.getByText('Form closed').count()).toBe(0);
    }
    await page.close();
  }, 30_000);
  it('selected grouped row gets focus after reset, and nested info Escape only closes the top layer', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } }); await page.goto(origin + '/__sheet-focus');
    const trigger = page.getByRole('button', { name: 'Grouped choice', exact: true }); await trigger.click();
    await page.waitForFunction(() => document.activeElement?.getAttribute('aria-selected') === 'true');
    const panel = page.locator('.mr-sheet'), info = panel.locator('.m-info-trigger');
    await panel.evaluate(el => { el.scrollTop = 0; });
    await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
    await info.click();
    const detail = page.locator('.m-info-layer'); await detail.waitFor();
    await page.evaluate(() => (window as any).__sheetToast());
    const message = page.locator('.m-toast-close'); await message.waitFor();
    const paint = await message.evaluate(el => {
      const rect = el.getBoundingClientRect();
      const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
      return { visible: hit?.closest('.m-toast-host') != null, rect: rect.toJSON(), hit: hit?.outerHTML.slice(0, 180), z: getComputedStyle(el).zIndex };
    });
    expect(paint.visible, JSON.stringify(paint)).toBe(true);
    await message.click();
    for (let index = 0; index < 4; index++) { await page.keyboard.press('Tab'); expect(await detail.evaluate(el => el.contains(document.activeElement))).toBe(true); }
    await page.keyboard.press('Escape'); await detail.waitFor({ state: 'detached' });
    expect(await panel.count()).toBe(1); expect(await info.evaluate(el => el === document.activeElement)).toBe(true);
    await page.keyboard.press('Escape'); await panel.waitFor({ state: 'detached' });
    expect(await trigger.evaluate(el => el === document.activeElement)).toBe(true); expect(await page.getByText('Form closed').count()).toBe(0);
    await trigger.click(); await page.waitForFunction(() => document.activeElement?.getAttribute('aria-selected') === 'true');
    await page.evaluate(() => (window as any).__sheetBack()); await panel.waitFor({ state: 'detached' });
    expect(await trigger.evaluate(el => el === document.activeElement)).toBe(true); await page.close();
  }, 30_000);
  it('keeps the footer within the visible viewport, with only the remaining gesture inset above IME', async () => {
    for (const [width, height, fontScale] of [[390, 844, 1], [320, 400, 2], [768, 700, 1]] as const) {
      const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 2 });
      await page.goto(origin + '/__sheet-focus');
      await page.locator('.m-form-foot').waitFor();
      await page.evaluate(({ height, fontScale }) => {
        const root = document.documentElement;
        root.dataset.theme = 'dark'; root.style.setProperty('--safe-t', '32px');
        root.style.setProperty('--safe-b', '20px'); root.style.setProperty('--font-scale', String(fontScale));
        root.style.setProperty('--m-vv-height', `${height}px`);
        root.style.setProperty('--m-vv-occluded-bottom', '0px');
      }, { height, fontScale });
      const geometry = async () => page.evaluate(() => {
        const panel = document.querySelector<HTMLElement>('.m-form-panel')!;
        const foot = document.querySelector<HTMLElement>('.m-form-foot')!;
        const body = document.querySelector<HTMLElement>('.m-form-body')!;
        return {
          panel: panel.getBoundingClientRect().toJSON(), foot: foot.getBoundingClientRect().toJSON(),
          body: body.getBoundingClientRect().toJSON(), paddingBottom: parseFloat(getComputedStyle(foot).paddingBottom),
          panelBg: getComputedStyle(panel).backgroundColor, footBg: getComputedStyle(foot).backgroundColor,
          docWidth: document.documentElement.scrollWidth,
        };
      });
      const normal = await geometry();
      expect(normal.panelBg, `${width} panel/footer background`).toBe(normal.footBg);
      expect(normal.paddingBottom, `${width} gesture inset`).toBe(26);
      expect(normal.foot.bottom, `${width} footer within panel`).toBeLessThanOrEqual(normal.panel.bottom + 0.5);
      expect(normal.docWidth, `${width} horizontal overflow`).toBeLessThanOrEqual(width);
      await page.getByRole('textbox', { name: 'Fixture text' }).focus();
      await page.evaluate(({ height }) => {
        document.documentElement.style.setProperty('--m-vv-height', `${height}px`);
        document.documentElement.style.setProperty('--m-vv-occluded-bottom', '362px');
      }, { height: Math.max(240, Math.round(height * .6)) });
      const ime = await geometry();
      expect(ime.paddingBottom, `${width} covered inset`).toBe(6);
      expect(ime.foot.bottom, `${width} footer in visible panel`).toBeLessThanOrEqual(ime.panel.bottom + 0.5);
      expect(ime.body.height, `${width} scrollable form body`).toBeGreaterThan(0);
      expect(await page.getByRole('textbox', { name: 'Fixture text' }).evaluate(el => el === document.activeElement)).toBe(true);
      await page.close();
    }
  }, 30_000);

  it('ActionSheet traps focus, yields Escape to nested details, and restores its trigger', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__sheet-focus');
      const trigger = page.getByRole('button', { name: 'Open actions', exact: true });
      await trigger.click();
      const sheet = page.getByRole('dialog', { name: 'Rule actions', exact: true });
      await page.waitForFunction(() => document.querySelector('[aria-label="Rule actions"]')?.contains(document.activeElement));
      for (let i = 0; i < 6; i++) {
        await page.keyboard.press(i % 2 ? 'Shift+Tab' : 'Tab');
        expect(await sheet.evaluate(el => el.contains(document.activeElement))).toBe(true);
      }
      await sheet.locator('.m-info-trigger').click();
      await page.keyboard.press('Escape');
      expect(await sheet.count()).toBe(1);
      await page.keyboard.press('Escape');
      await sheet.waitFor({ state: 'detached' });
      expect(await trigger.evaluate(el => el === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  });
  it('pointer drag uses layout rectangles with unequal heights, edge grabs, scroll and cancellation', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__sheet-focus?drag');
      const rows = page.locator('#drag-list > .mr-row');
      await rows.first().waitFor();
      await page.locator('#drag-list').evaluate(el => { el.scrollTop = 60; });
      const second = await rows.nth(1).boundingBox();
      const grip = await rows.nth(0).locator('.mr-grip').boundingBox();
      if (!second || !grip) throw new Error('missing real row geometry');
      const x = grip.x + grip.width / 2;
      await page.mouse.move(x, grip.y + 2); await page.mouse.down();
      await page.waitForTimeout(350);
      await page.mouse.move(x, second.y + second.height / 2 - 1);
      await page.mouse.up();
      expect(await page.evaluate(() => (window as any).__reorders)).toEqual([]);
      const currentGrip = await rows.nth(0).locator('.mr-grip').boundingBox();
      if (!currentGrip) throw new Error('missing grip');
      await page.mouse.move(x, currentGrip.y + 2); await page.mouse.down();
      await page.waitForTimeout(350);
      await page.mouse.move(x, second.y + second.height / 2 + 2);
      await page.mouse.up();
      expect(await page.evaluate(() => (window as any).__reorders)).toEqual([{id:'a',to:1}]);
      const nextGrip = await rows.nth(1).locator('.mr-grip').boundingBox();
      if (!nextGrip) throw new Error('missing moved grip');
      await page.mouse.move(nextGrip.x + 2, nextGrip.y + 2); await page.mouse.down();
      await page.waitForTimeout(350);
      await rows.nth(1).locator('.mr-grip').dispatchEvent('pointercancel');
      await page.mouse.up();
      expect(await page.locator('.mr-row.dragging').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__reorders)).toEqual([{id:'a',to:1}]);
    } finally { await page.close(); }
  });
});
