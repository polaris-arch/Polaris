import path from 'node:path';
import zhCN from '@/i18n/locales/zh-CN.json';
import { chromium, webkit, type Browser, type Locator } from '@playwright/test';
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
import { installAndroidFoldLayout, installIosLayout } from '/src/mobile/ios-layout';
import { installMobileVisibleViewport } from '/src/mobile/visible-viewport';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { toast } from '/src/lib/error-handler';
import { IPC_CHANNELS as C } from '/src/domain/ipc-channels';
import { dismissTop, useDismissableLayer } from '/src/mobile/back-stack';
import { installSheetTriggerCapture } from '/src/mobile/sheet-trigger';
import { installPointerFocus } from '/src/mobile/pointer-focus';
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
const rowNodes=location.search.includes('native-node-pickers') ? [
 {id:'fixture-vless',name:'Native VLESS fixture',protocol:'vless',address:'192.0.2.7',port:443},
 {id:'fixture-trojan',name:'Native Trojan fixture',protocol:'trojan',address:'192.0.2.8',port:443},
] : location.search.includes("node-row-close") ? [{id:"node-a", name:"Verified node", protocol:"vless", address:"198.51.100.7", port:443}]
 : location.search.includes('node-sub') ? [{id:'sub-node',name:'Subscribed node',protocol:'vless',address:'198.51.100.9',port:443,subscriptionId:'sub-a'}] : [];
const subscriptions=location.search.includes('node-sub') ? [{id:'sub-a',name:'Fixture sub',url:'https://sub.example.test',enabled:true}] : [];
const placementFixture=location.search.includes('rule-placement-target');
const placementRule={id:'fixture-placement-rule',type:'domain',values:['placement.example.test'],action:'direct',enabled:true,remarks:'Placement fixture'};
if(placementFixture){
 const {useAppStore}=await import('/src/store/app-store');
 window.__setPlacementTarget=on=>useAppStore.setState({rules:on?[placementRule]:[]});
 window.__placementWrites=[];
}
if (rowNodes.length) { const {useAppStore}=await import("/src/store/app-store"); useAppStore.setState({servers:rowNodes,config:{servers:rowNodes,subscriptions}}); }
const networkProfiles=location.search.includes('scene-rows') ? Array.from({length:12},(_,index)=>({
 id:'scene-'+index,name:'Test network '+(index+1),enabled:true,match:{ssids:['Fixture Wi-Fi '+(index+1)]},
})) : [];
const PendingBar=location.search.includes('pending-actions') && (await import('/src/mobile/MobilePendingBar')).MobilePendingBar;
if (PendingBar) {
 const {useStagedConfigStore}=await import('/src/store/staged-config-store');
 if (location.search.includes('two-pending')) {
  useStagedConfigStore.setState({baseline:{servers:[],subscriptions:[],rules:[],networkProfiles,proxyMode:'smart',appRoutingEnabled:false},enabled:true});
  useStagedConfigStore.getState().stage({id:'logLevel',kind:'setting',label:'Staged fixture change',entityPath:['logLevel'],nextValue:'debug'});
  useStagedConfigStore.getState().stage({id:'appRoutingEnabled',kind:'setting',label:'Second fixture change',entityPath:['appRoutingEnabled'],nextValue:true});
 } else {
  useStagedConfigStore.setState({entries:Array.from({length:location.search.includes('long-pending') ? 20 : 1},(_,i)=>({id:i===0?'fixture-draft':'fixture-draft-'+i,label:i===0?'Staged fixture change':'Change '+i}))});
 }
}
const connectionActions=new URLSearchParams(location.search).has('connection-actions');
const DnsDefaults=location.search.includes('dns-picker-book') && (await import('/src/mobile/settings/DnsPage')).DnsDefaultsRows;
if(DnsDefaults)await import('/src/mobile/settings/settings.css');
const FormHost=(NodeScreen || RulesScreen) && (await import('/src/mobile/forms/MobileFormHost')).MobileFormHost;
window.__sheetBack=dismissTop;
installPointerFocus();
if (location.search.includes('picker-trigger-pane')) installSheetTriggerCapture();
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
  <MobileSelect aria-label="Simple choice" value={value} pinFirstOption={location.search.includes('pinned-choice')} onChange={event=>setValue(event.currentTarget.value)}>{options.map(option=><option key={option.id} value={option.id}>{option.label}</option>)}</MobileSelect>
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
 const [unanchored,setUnanchored]=useState(false);
 if(DnsDefaults)window.__nativeTabs.openUnanchored=()=>setUnanchored(true);
 const [theme,setTheme]=useState(location.search.includes('theme-hydration') ? undefined : 'system');
 window.__nativeTabs.theme=setTheme;
 const pushed=usePushedPage(active);
 const localizedHeader=new URLSearchParams(location.search).has('localized-back');
 const onBack=()=>setPushedPage(active,null);
 const pageLayer=useDismissableLayer(localizedHeader && pushed!==null,onBack,'bottom');
 useEffect(()=>installMobileNavigator(setActive),[]);
 return <>
  <MobileShell active={active} onSelect={setActive} locked={locked} uiTheme={theme}
    pendingBar={PendingBar ? <PendingBar /> : location.search.includes('tabletop-dock') ? undefined
      : !location.search.includes('no-pending') && <button type="button">Apply pending changes</button>}>
   {NodeScreen && active==='nodes' ? <NodeScreen /> : RulesScreen && active==='rules' ? <RulesScreen /> : connectionActions && active==='connections' ? <NativeConnectionActionsFixture /> : <section className={localizedHeader ? 'ms-detail' : undefined} style={{minHeight:2000}}>
    <p data-active>{active}{pushed ? '/'+pushed : ''}</p>
    {DnsDefaults && <div className="mr-dns-workspace"><div className="mr-card"><div className="mr-dns-default-options">
     <DnsDefaults config={{dnsDefaults:{realQueryFallbackAction:{type:'reject'}}}} ruleCard write={()=>{window.__nativeTabs.dnsWrites=(window.__nativeTabs.dnsWrites??0)+1;}} />
    </div></div></div>}
    {DnsDefaults && <SelectSheetPanel label="Unanchored grouped picker" bookPlacement="trigger" groups={groups}
      open={unanchored} openGroupIds={defaults} onClose={()=>setUnanchored(false)} onSelect={()=>{}} value="32" closeLabel="Close choice"/>}
    {pushed && (localizedHeader
      ? <SettingsHeader title="Settings fixture" onBack={onBack} backLabel={t('mobileSettings.back')} pageLayer={pageLayer} pageId={pushed}/>
      : <button onClick={onBack}>Back from detail</button>)}
    <button onClick={()=>setDialog(true)}>Open tab-blocking form</button>
    {location.search.includes('tabletop-sheet-test') && <MobileInfo title="Read-only fixture" details={<p>Details stay below the hinge.</p>} />}
    {location.search.includes('delayed-backdrop') && <MobileSelect aria-label="Theme test choice" value="32" onChange={()=>{}}>
      {options.map(option=><option key={option.id} value={option.id}>{option.label}</option>)}
    </MobileSelect>}
    <button onClick={()=>setLocked(value=>!value)}>{locked ? 'Unlock fixture' : 'Lock fixture'}</button>
   </section>}
  </MobileShell>
  {FormHost && <FormHost />}
  {dialog && <FormSheet title="Native tabs form" closeLabel="Close native tabs form" cancelLabel="Cancel" submitLabel="Save"
    compact={location.search.includes('short-pane-sheet')}
    closeLocked={closeLocked} onSubmit={()=>{
      if(location.search.includes('ime-reveal-test'))window.__nativeTabs.imeSaveCount=(window.__nativeTabs.imeSaveCount??0)+1;
    }} onRequestClose={()=>pageActionFixture || location.search.includes('tabletop-sheet-test') ? setConfirm(true) : setDialog(false)}>
    <button style={{visibility:'hidden'}}>Hidden fixture action</button>
    <button aria-hidden="true">Decorative fixture action</button>
    <button tabIndex={-1}>Pointer-only fixture action</button>
    {location.search.includes('ime-reveal-test') && <div aria-hidden="true" style={{minHeight:110}} />}
    {!location.search.includes('short-pane-sheet') && <input aria-label="Native tabs text" />}
    {location.search.includes('tabletop-sheet-test') && <>
      <MobileSelect aria-label="Stacked chooser" value="32" onChange={()=>{}}>
        {options.map(option=><option key={option.id} value={option.id}>{option.label}</option>)}
      </MobileSelect>
      {options.map(option=><p key={option.id}>{option.label}</p>)}
    </>}
  </FormSheet>}
  {confirm && <FormSheet compact title="Discard draft?" closeLabel="Keep editing" cancelLabel="Cancel" submitLabel="Discard"
    onSubmit={()=>{setConfirm(false);setDialog(false);}} onRequestClose={()=>setConfirm(false)} />}
 </>;
}
const root=createRoot(document.getElementById('root'));
if(location.search.includes('native-tabs')){
 document.documentElement.dataset.mobileOs=location.search.includes('android-theme')?'android':'ios';
 document.documentElement.dataset.theme=location.search.includes('android-theme')?'light':'dark';
 window.__polarisIosPresentsCards=location.search.includes('native-card');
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
  if(placementFixture&&/^(rules_(add|update|delete|remove)|config_(save|apply|replace))/.test(command))window.__placementWrites.push(command);
  if(command===C.CONFIG_GET)return Promise.resolve({success:true,data:{servers:rowNodes,subscriptions,rules:[],networkProfiles,proxyMode:'smart',appRoutingEnabled:false}});
  if(command===C.CONFIG_SAVE&&PendingBar)return new Promise(resolve=>{
   window.__finishPendingSave=()=>resolve({success:true,data:{status:'saved',config:args.config,version:'fixture-saved',savedOffline:true}});
  });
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
 if(location.search.includes('ime-reveal-test')) window.__installVisibleViewport=()=>installMobileVisibleViewport(window,document.documentElement);
 if(location.search.includes('pane-layout')) window.__installPaneLayout=
   document.documentElement.dataset.mobileOs==='ios' ? installIosLayout : installAndroidFoldLayout;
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
  it('paints one shared Duo Web Close role across forms, choices, information and Toast, not Cancel or other platforms', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 626, height: 890 } });
    try {
      await page.goto(origin + '/__sheet-focus');
      const form = page.getByRole('dialog', { name: 'Editing fixture' });
      const close = form.getByRole('button', { name: 'Close form' });
      const cancel = form.getByRole('button', { name: 'Cancel edit' });
      await close.waitFor();
      const filter = (control: Locator) => control.evaluate(el => getComputedStyle(el).backdropFilter);
      const glass = 'blur(12px) saturate(1.15)';
      const shape = (os: string, horizontal: string, pad = false) => page.evaluate(({ os, horizontal, pad }) => {
        const root = document.documentElement;
        root.dataset.mobileOs = os;
        root.dataset.iosLayoutSource = 'uikit-viewport';
        root.dataset.iosHorizontalSizeClass = horizontal;
        root.dataset.iosVerticalSizeClass = 'regular';
        root.toggleAttribute('data-ios-pad', pad);
      }, { os, horizontal, pad });
      for (const [os, horizontal, pad] of [
        ['ios', 'compact', false], ['android', 'regular', false], ['ios', 'regular', true],
      ] as const) {
        await shape(os, horizontal, pad);
        expect(await filter(close)).toBe('none');
      }
      await shape('ios', 'regular');
      expect(await close.getAttribute('data-mobile-close')).toBe('');
      expect(await filter(close)).toBe(glass);
      const guidePaint = (theme: 'light' | 'dark') => close.evaluate((el, theme) => {
        const root = el.ownerDocument.documentElement;
        root.dataset.iosNativeBar = '';
        root.dataset.theme = theme;
        return getComputedStyle(el).backgroundColor;
      }, theme);
      const lightGuide = await guidePaint('light');
      const darkGuide = await guidePaint('dark');
      expect(lightGuide).not.toBe(darkGuide);
      expect(await guidePaint('light')).toBe(lightGuide);

      expect(await cancel.getAttribute('data-mobile-close')).toBeNull();
      expect(await filter(cancel)).toBe('none');

      await page.evaluate(() => (window as any).__sheetToast());
      const toast = page.getByRole('button', { name: 'Dismiss message' });
      await toast.waitFor();
      expect(await toast.getAttribute('data-mobile-close')).toBe('');
      expect(await filter(toast)).toBe(glass);
      const session = await page.context().newCDPSession(page);
      await session.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-transparency', value: 'reduce' }] });
      expect(await filter(close)).toBe('none');
      expect(await filter(toast)).toBe('none');
      await session.send('Emulation.setEmulatedMedia', { features: [] });

      await form.getByRole('combobox', { name: 'Simple choice' }).click();
      const picker = page.getByRole('dialog', { name: 'Simple choice' });
      const pickerClose = picker.getByRole('button', { name: 'Close' });
      expect(await filter(pickerClose)).toBe(glass);
      await pickerClose.click();
      await picker.waitFor({ state: 'detached' });
      await form.getByRole('button', { name: 'Open actions' }).click();
      const actions = page.getByRole('dialog', { name: 'Rule actions' });
      const actionClose = actions.getByRole('button', { name: 'Close actions' });
      expect(await filter(actionClose)).toBe(glass);
      await actions.getByRole('button', { name: /Nested explanation/i }).click();
      const info = page.getByRole('dialog', { name: 'Nested explanation' });
      const infoClose = info.getByRole('button', { name: 'Close' });
      expect(await filter(infoClose)).toBe(glass);
      await infoClose.click();
      await info.waitFor({ state: 'detached' });
      await actionClose.click();
      await actions.waitFor({ state: 'detached' });
      await close.click();
      await form.waitFor({ state: 'detached' });
    } finally { await page.close(); }
  }, 15_000);
  it('keeps the privacy lock visible while a UIKit card arrives or leaves', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 626, height: 890 } });
    try {
      await page.goto(origin + '/__sheet-focus');
      const form = page.getByRole('dialog', { name: 'Editing fixture' });
      await form.waitFor();
      await page.evaluate(() => {
        const lock = document.createElement('div');
        lock.setAttribute('role', 'dialog');
        lock.dataset.overlay = 'privacy-lock';
        document.body.append(lock);
      });
      const lock = page.locator('[data-overlay="privacy-lock"]');
      const opacity = (target: Locator) => target.evaluate(el => getComputedStyle(el).opacity);
      for (const card of ['pending', 'closing']) {
        await page.evaluate(card => { document.documentElement.dataset.iosCard = card; }, card);
        expect([await opacity(form), await opacity(lock)]).toEqual(['0', '1']);
      }
    } finally { await page.close(); }
  }, 15_000);
  it.each(['light', 'dark'] as const)('keeps the Duo UIKit Nodes command chooser alive through native suspension (%s)', async (colorScheme) => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 626, height: 890 }, colorScheme, hasTouch: true });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&node-actions&native-node-pickers');
      await page.waitForFunction(() => Boolean((window as any).__nativeTabs));
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        width: 626, height: 890, keyboardVisibleBottom: 890,
        horizontalSizeClass: 'regular', verticalSizeClass: 'regular',
        reservedRegions: [{ kind: 'occlusion', x: 250, y: 0, width: 126, height: 28 }],
      }));
      const request = (after?: string) => page.waitForFunction(afterId => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action?.id !== afterId && action?.placement === 'bottom-companion' && action.items[0]?.kind === 'commands' && action.id;
      }, after).then(handle => handle.jsonValue() as Promise<string>);
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.perform(id, 'commands'), id);
      const clear = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.clear(id), id);
      const slot = page.locator('.m-native-commands-bridge[data-ios-page-id="nodes"]');
      const panel = page.locator('.m-native-commands-panel');
      const protocol = panel.getByRole('combobox', { name: 'Protocol', exact: true });
      const filter = page.getByRole('dialog', { name: 'Protocol', exact: true });
      const sort = panel.getByRole('combobox', { name: 'Sort By', exact: true });
      const sorter = page.getByRole('dialog', { name: 'Sort By', exact: true });
      const vless = page.getByText('Native VLESS fixture', { exact: true });
      const trojan = page.getByText('Native Trojan fixture', { exact: true });
      let id = await request();
      expect(await present(id)).toBe(true);
      await perform(id);
      expect(await panel.evaluate(element => {
        const paint = getComputedStyle(element);
        return [(element as HTMLElement).offsetWidth, paint.paddingInlineStart, paint.borderTopColor];
      })).toEqual([202, '6px', 'rgba(0, 0, 0, 0)']);
      // The page's inset button face stays out of the panel, where a tile is its own face.
      expect(await panel.locator('button').evaluateAll(buttons =>
        buttons.filter(button => getComputedStyle(button, '::before').content !== 'none').map(button => button.textContent))).toEqual([]);
      // A press on the empty part of UIKit's bar closes it too.
      await page.evaluate(() => window.dispatchEvent(new Event('polaris:ios-outside-press')));
      await expect.poll(() => panel.getAttribute('data-expanded')).toBe('false');
      await perform(id);
      await expect.poll(() => panel.getAttribute('data-expanded')).toBe('true');
      await protocol.tap();
      await filter.getByRole('option', { name: 'trojan', exact: true }).waitFor();
      await expect.poll(() => slot.getAttribute('data-ios-page-action-suspended')).toBe('');
      expect(await panel.count()).toBe(1);
      expect(await panel.isVisible()).toBe(false);
      expect(await present(id)).toBe(false);

      await filter.getByRole('button', { name: 'Close', exact: true }).tap();
      await filter.waitFor({ state: 'detached' });
      const superseded = id;
      id = await request(superseded);
      await clear(superseded);
      expect(await slot.getAttribute('data-ios-page-action-suspended')).toBe('');
      expect(await panel.isVisible()).toBe(false);
      expect(await present(id)).toBe(true);
      await protocol.waitFor();
      await expect.poll(() => protocol.evaluate(button => button === document.activeElement)).toBe(true);

      await sort.press('Enter');
      await sorter.getByRole('option', { name: 'Import Order', exact: true }).press('Enter');
      await sorter.waitFor({ state: 'detached' });
      await expect.poll(() => page.getByText(/^Native (VLESS|Trojan) fixture$/).allTextContents())
        .toEqual(['Native VLESS fixture', 'Native Trojan fixture']);
      id = await request(id);
      expect(await present(id)).toBe(true);
      await expect.poll(() => panel.getAttribute('data-expanded')).toBe('false');
      await perform(id);
      await protocol.tap();
      await filter.getByRole('option', { name: 'trojan', exact: true }).tap();
      await filter.waitFor({ state: 'detached' });
      await vless.waitFor({ state: 'detached' });
      await trojan.waitFor();
      id = await request(id);
      expect(await present(id)).toBe(true);
      await expect.poll(() => panel.getAttribute('data-expanded')).toBe('false');
      await perform(id);
      await protocol.tap();
      await expect.poll(() => filter.getByRole('option', { name: 'trojan', exact: true }).getAttribute('aria-selected')).toBe('true');

      if (colorScheme === 'light') {
        // Reject the fresh placement without ever acknowledging it.
        await filter.getByRole('button', { name: 'Close', exact: true }).tap();
        await filter.waitFor({ state: 'detached' });
        await clear(await request(id));
      } else {
        // A genuinely unavailable native bridge must not resume the old panel.
        await page.evaluate(() => (window as any).__nativeTabs.unavailable());
      }
      await filter.waitFor({ state: 'detached' });
      await panel.waitFor({ state: 'detached' });
      expect(await slot.getAttribute('data-ios-page-action-suspended')).toBeNull();
      await page.locator('.mn-toolbar').getByRole('combobox', { name: 'Protocol', exact: true }).tap();
      await filter.getByRole('option', { name: 'trojan', exact: true }).waitFor();
    } finally { await page.close(); }
  }, 20_000);
  it.each(['flat portrait', 'compact flat portrait', 'horizontal tabletop'] as const)('offers one UIKit companion for a safe %s pane and waits for native acceptance', async (posture) => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 626, height: 890 } });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&node-actions&pane-layout');
      await page.waitForFunction(() => Boolean((window as any).__installPaneLayout));
      const tabletop = posture === 'horizontal tabletop';
      const compact = posture === 'compact flat portrait';
      const wide = {width:626,height:890,top:compact ? 22 : 0,bottom:90,keyboardVisibleBottom:890,
        horizontalSizeClass:posture === 'flat portrait' ? 'regular' : 'compact',verticalSizeClass:'regular'};
      const safeRegions = tabletop ? [{kind:'division',x:0,y:439,width:626,height:12}]
        : [{kind:'occlusion',x:250,y:0,width:126,height:28}];
      const publish = (layout: object) => page.evaluate(value => (window as any).__nativeTabs.viewport(false, true, value), layout);
      await page.evaluate(rtl => {
        if (rtl) document.documentElement.dir = 'rtl';
        document.documentElement.dataset.iosLayoutSource = 'uikit-viewport';
        (window as any).__installPaneLayout();
      }, compact);
      await publish({ ...wide, reservedRegions: safeRegions });
      if (tabletop) await page.locator('html[data-fold-posture="tabletop"]').waitFor();
      const companion = await page.waitForFunction(() => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action?.placement === 'bottom-companion' ? action : null;
      }).then(handle => handle.jsonValue());
      const slot = page.locator('.m-native-commands-bridge[data-ios-page-id="nodes"]');
      const panel = page.locator('.m-native-commands-panel');
      expect(companion.items.map((item: {kind: string}) => item.kind)).toEqual(['commands']);
      expect(await slot.getAttribute('data-ios-page-action-native')).toBeNull();
      await page.evaluate(({id}) => window.__polarisIosPageAction?.perform(id, 'commands'), companion);
      expect(await panel.count()).toBe(0);
      expect(await page.evaluate(({id}) => window.__polarisIosPageAction?.present(id), companion)).toBe(true);
      // The companion belongs to UIKit's centered group, not the edge of the screen.
      const source = { x: compact ? 16 : 420, y: 800, width: 60, height: 60 };
      await page.evaluate(({id, source}) => window.__polarisIosPageAction?.perform(id, 'commands', source),
        { id: companion.id, source });
      await panel.locator('button').first().waitFor();
      const box = (await panel.boundingBox())!;
      const [x, y] = await panel.evaluate(el => getComputedStyle(el).transformOrigin.split(' ').map(parseFloat));
      expect(box.x + x).toBeCloseTo(source.x + source.width / 2, 0);
      expect(box.y + y).toBeCloseTo(source.y + source.height / 2, 0);
      expect(box.x).toBeGreaterThan(0);
      expect(box.y + box.height).toBeLessThan(source.y);
      if (tabletop) expect(box.y).toBeGreaterThan(451);
      await panel.locator('button:enabled').first().click({ trial: true, timeout: 1500 });

      // A lower occlusion invalidates that placement; the old action cannot be replayed.
      await publish({ ...wide, reservedRegions: [...safeRegions, {kind:'occlusion',x:500,y:760,width:100,height:40}] });
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1)?.pageAction);
      expect(await page.evaluate(({id}) => window.__polarisIosPageAction?.present(id), companion)).toBe(false);
      expect(await slot.getAttribute('data-ios-page-action-native')).toBeNull();
      await panel.waitFor({ state: 'detached' });

      for (const geometry of [
        { ...wide, width:590, reservedRegions:[] },
        { ...wide, reservedRegions:[{kind:'division',x:306,y:0,width:14,height:890}] },
        { ...wide, reservedRegions:[{kind:'division',x:0,y:790,width:626,height:12}] },
      ]) {
        await publish(geometry);
        await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
        expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction)).toBeUndefined();
        expect(await slot.getAttribute('data-ios-page-action-native')).toBeNull();
      }
    } finally { await page.close(); }
  });

  it('keeps Android system appearance live after hydration and releases it on unmount', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', colorScheme: 'light' });
    try {
      await page.addInitScript(() => {
        (window as any).polarisStatusBar = { postMessage: (mode: string) => { document.documentElement.dataset.launchMode = mode; } };
      });
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&theme-hydration');
      await page.locator('.m-nav').waitFor();
      const setTheme = (theme: string) => page.evaluate(theme => (window as any).__nativeTabs.theme(theme), theme);
      const checkTheme = (theme: string) => page.waitForFunction(theme => document.documentElement.dataset.theme === theme, theme, { timeout: 3000 });
      const launchMode = () => page.locator('html').getAttribute('data-launch-mode');
      await checkTheme('light');
      expect(await launchMode()).toBeNull();
      await setTheme('light');
      await page.waitForSelector('html[data-launch-mode="mode:light"]', { state: 'attached' });
      await setTheme('system');
      await page.waitForSelector('html[data-launch-mode="mode:system"]', { state: 'attached' });
      await page.emulateMedia({ colorScheme: 'dark' });
      await checkTheme('dark');
      expect(await launchMode()).toBe('mode:system');
      await page.evaluate(() => {
        document.documentElement.dataset.theme = 'light';
        document.dispatchEvent(new Event('visibilitychange'));
      });
      await checkTheme('dark');
      await page.emulateMedia({ colorScheme: 'light' });
      await checkTheme('light');
      await setTheme('dark');
      await checkTheme('dark');
      expect(await launchMode()).toBe('mode:dark');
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
  it('keeps the inline modal Close and draft across resized Duo and stacked confirmation', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&page-action');
      const close = page.locator('button[data-ios-page-action][aria-label="Close native tabs form"]');
      await close.waitFor();
      const viewport = async (width: number, height: number, wide: boolean) => {
        await page.setViewportSize({ width, height });
        await page.evaluate(({ width, height, wide }) => (window as any).__nativeTabs.viewport(false, true, {
          width, height, keyboardVisibleBottom: height, horizontalSizeClass: wide ? 'regular' : 'compact',
          ...(!wide ? { verticalBarSide: 'right', verticalBarLayout: { frame: { x: width - 80, y: 0, width: 80, height } } } : {}),
        }), { width, height, wide });
      };
      await viewport(390, 844, false);
      await page.locator('.m-shell[data-navigation="native"]').waitFor();
      const draft = page.getByRole('textbox', { name: 'Native tabs text' });
      await draft.fill('An unsaved draft');
      await viewport(844, 460, true);
      expect(await close.isVisible()).toBe(true);
      expect(await draft.inputValue()).toBe('An unsaved draft');
      await page.getByRole('dialog', { name: 'Native tabs form' }).getByRole('button', { name: 'Save', exact: true }).focus();
      await page.keyboard.press('Tab');
      expect(await close.evaluate(button => document.activeElement === button)).toBe(true);
      const compact = page.getByRole('dialog', { name: 'Discard draft?' });
      await close.click();
      await compact.waitFor();
      await expect.poll(() => close.isVisible()).toBe(false);
      expect(await compact.locator('.m-sheet-close').isVisible()).toBe(true);
      expect(await compact.getByRole('button', { name: 'Cancel', exact: true }).isVisible()).toBe(true);
      expect(await compact.getByRole('button', { name: 'Discard', exact: true }).isVisible()).toBe(true);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.some((call: any) => call.pageAction?.items[0]?.kind === 'close'))).toBe(false);
      await compact.locator('.m-sheet-close').click();
      await close.waitFor();

      await page.evaluate(() => (window as any).__nativeTabs.closeLocked(true));
      await expect.poll(() => close.isDisabled()).toBe(true);
      await page.keyboard.press('Escape');
      expect(await page.evaluate(() => (window as any).__sheetBack())).toBe(true);
      expect(await compact.count()).toBe(0);
      expect(await draft.inputValue()).toBe('An unsaved draft');

      await page.evaluate(() => {
        document.documentElement.dir = 'rtl';
        (window as any).__nativeTabs.closeLocked(false);
        (window as any).__nativeTabs.unavailable();
      });
      await expect.poll(() => close.isEnabled()).toBe(true);
      await close.click();
      await compact.waitFor();
      await compact.locator('.m-sheet-close').click();
      await close.waitFor();
    } finally { await page.close(); }
  });
  it.each(['light', 'dark'] as const)('shows one compact primary action and a detail affordance in %s', async (colorScheme) => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 }, colorScheme });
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

  it('keeps the Android pending details below the backdrop with one local Close', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 844, height: 390 }, hasTouch: true });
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
      const close = dialog.locator('.m-sheet-close');
      expect(await close.count()).toBe(1);
      await close.click();
      await dialog.waitFor({ state: 'detached' });
      await expect.poll(() => page.locator('.m-pending-text').evaluate(button => button === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  });
  it.each(['revert', 'save', 'save with another sheet'] as const)('restores usable focus after pending %s', async (action) => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pending-actions&two-pending');
      const pending = page.locator('.m-pending');
      const detail = pending.locator('button.m-pending-text');
      const sheet = pending.getByRole('dialog');
      const revert = sheet.getByRole('button', { name: 'Revert This Change' });
      await detail.press('Enter');
      await revert.first().click();
      expect(await revert.count()).toBe(1);
      if (action === 'revert') {
        await revert.press('Enter');
      } else {
        await page.keyboard.press('Escape');
        await sheet.waitFor({ state: 'detached' });
        expect(await detail.evaluate(el => el === document.activeElement)).toBe(true);
        await pending.getByRole('button', { name: 'Save', exact: true }).press('Enter');
        await page.waitForFunction(() => typeof (window as any).__finishPendingSave === 'function');
        if (action === 'save with another sheet') {
          await page.getByRole('button', { name: 'Open tab-blocking form' }).click();
          await page.getByRole('dialog', { name: 'Native tabs form' }).waitFor();
        }
        await page.evaluate(() => (window as any).__finishPendingSave());
      }
      await pending.waitFor({ state: 'detached' });
      if (action === 'save with another sheet') {
        const overlay = page.getByRole('dialog', { name: 'Native tabs form' });
        await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
        await expect.poll(() => overlay.evaluate(el => el.contains(document.activeElement))).toBe(true);
        await page.keyboard.press('Escape');
        await overlay.waitFor({ state: 'detached' });
      } else {
        await expect.poll(() => page.evaluate(() => document.activeElement?.matches('.m-page')
          ? '.m-page' : document.activeElement?.tagName)).toBe('.m-page');
        await page.keyboard.press('Tab');
        expect(await page.getByRole('button', { name: 'Open tab-blocking form' }).evaluate(el => el === document.activeElement)).toBe(true);
      }
    } finally { await page.close(); }
  });

  it('keeps one in-card Close for pending read-only detail with a Duo guide', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&pending-actions');
      const trigger = page.locator('.m-pending-text');
      await trigger.click();
      const dialog = page.getByRole('dialog');
      const close = dialog.locator('.m-sheet-close');
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        verticalBarSide: 'right', verticalBarLayout: { frame: { x: 310, y: 0, width: 80, height: 844 } },
      }));
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.length >= 2);
      expect(await close.isVisible()).toBe(true);
      expect(await dialog.getByRole('button', { name: 'Close', exact: true }).count()).toBe(1);
      expect(await dialog.getByText('Staged fixture change').isVisible()).toBe(true);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction)).toBeUndefined();
      await close.click();
      await dialog.waitFor({ state: 'detached' });
      await expect.poll(() => trigger.evaluate(node => document.activeElement === node)).toBe(true);
    } finally { await page.close(); }
  });
  it.each([[844, 460], [740, 900], [390, 844]])('uses a separate native Back without replacing Settings at %i×%i', async (width, height) => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&localized-back');
      await page.locator('.m-nav').waitFor();
      await page.evaluate(({width, height}) => {
        const tabs = (window as any).__nativeTabs;
        tabs.viewport(false, true, { width, height, keyboardVisibleBottom: height,
          horizontalSizeClass: width >= 600 ? 'regular' : 'compact',
          verticalBarSide: width > height ? 'right' : undefined });
        tabs.go('settings', 'update');
      }, {width, height});
      for (const [locale, label, rtl] of [
        ['en-US', 'Back', false], ['zh-CN', '返回', false], ['zh-TW', '返回', false],
        ['ru', 'Назад', false], ['fa', 'بازگشت', true],
      ] as const) {
        await page.evaluate(locale => (window as any).__nativeTabs.language(locale), locale);
        await page.waitForFunction(({ locale, label, rtl, horizontal }) => {
          const snapshot = (window as any).__nativeTabs.calls.at(-1);
          const action = snapshot?.pageAction;
          return snapshot?.visible && snapshot.selected === 'settings' &&
            snapshot.items.length === 5 && snapshot.items.find((item:any) => item.id === 'settings')?.title !== label &&
            action?.placement === (horizontal ? undefined : 'bottom-companion') &&
            document.documentElement.lang === locale && action.items[0]?.kind === 'back' &&
            action.items[0].label === label && action.rtl === rtl;
        }, { locale, label, rtl, horizontal: width > height });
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
      await page.waitForFunction(() => {
        const snapshot = (window as any).__nativeTabs.calls.at(-1);
        return snapshot?.visible && snapshot.selected === 'settings' && !snapshot.pageAction;
      });
      expect(await page.locator('[data-ios-page-action-native]').count()).toBe(0);
    } finally { await page.close(); }
  });
  it.each([false, true])('uses the appropriate Duo sheet Close and restores independent Back (tabletop: %s)', async tabletop => {
    const width = 626, height = 890;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&localized-back');
      await page.locator('.m-nav').waitFor();
      await page.evaluate(({width, height, tabletop}) => {
        const tabs = (window as any).__nativeTabs;
        tabs.viewport(false, true, { width, height, keyboardVisibleBottom: height,
          horizontalSizeClass: tabletop ? 'compact' : 'regular', verticalSizeClass: 'regular',
          reservedRegions: tabletop ? [{kind: 'division', orientation: 'horizontal', x: 0, y: 439, width, height: 12}] : [] });
        tabs.go('settings', 'update');
      }, {width, height, tabletop});
      const getAction = (placement: string, kind: string, visible: boolean) =>
        page.waitForFunction(({kind, placement, visible}) => {
          const snapshot = (window as any).__nativeTabs.calls.at(-1);
          const action = snapshot?.pageAction;
          return snapshot?.visible === visible && action?.placement === placement && action.items[0]?.kind === kind && action;
        }, {kind, placement, visible}).then(handle => handle.jsonValue());
      const first = await getAction('bottom-companion', 'back', true);
      expect(await page.evaluate(id => window.__polarisIosPageAction?.present(id), first.id)).toBe(true);
      await page.getByRole('button', {name: 'Open tab-blocking form'}).click();
      const button = page.locator('[role=dialog] [data-ios-page-action=close]');
      await page.waitForFunction(() => {
        const snapshot = (window as any).__nativeTabs.calls.at(-1);
        return snapshot?.visible === false && !snapshot.pageAction;
      });
      expect(await page.evaluate(id => window.__polarisIosPageAction?.present(id), first.id)).toBe(false);
      expect(await button.count()).toBe(1);
      await button.click();
      await page.getByRole('dialog').waitFor({state: 'detached'});
      const restored = await getAction('bottom-companion', 'back', true);
      expect(restored.id).not.toBe(first.id);
      expect(await page.locator('[data-back=settings]').count()).toBe(1);
    } finally { await page.close(); }
  });
  it.each(['flat portrait', 'tabletop', 'side rail'] as const)('assigns one Close to the actual node row card in %s', async mode => {
    const rail = mode === 'side rail';
    const width = rail ? 520 : 626, height = rail ? 626 : 890;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height } });
    page.setDefaultTimeout(5_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&node-actions&node-row-close');
      const trigger = page.locator('.mn-row-more').first();
      await trigger.waitFor();
      const layout = {
        width, height, keyboardVisibleBottom: height,
        horizontalSizeClass: mode === 'flat portrait' ? 'regular' : 'compact',
        verticalSizeClass: 'regular',
        ...(rail ? { verticalBarSide: 'left', verticalBarLayout: { frame: { x: 0, y: 42, width: 56, height: 570 } } } : {}),
        ...(mode === 'tabletop' ? { reservedRegions: [{ kind: 'division', x: 0, y: 439, width, height: 12 }] } : {}),
      };
      const viewport = (value: object) => page.evaluate(value => (window as any).__nativeTabs.viewport(false, true, value), value);
      await viewport(layout);
      await trigger.click();
      const dialog = page.getByRole('dialog', { name: 'Verified node' });
      const close = dialog.locator('.mn-sheet-close');
      await page.waitForFunction(() => {
        const snapshot = (window as any).__nativeTabs.calls.at(-1);
        return snapshot?.visible === false && !snapshot.pageAction;
      });
      expect(await close.count()).toBe(1);
      await close.click();
      await dialog.waitFor({ state: 'detached' });
      await expect.poll(() => trigger.evaluate(button => button === document.activeElement)).toBe(true);
    } finally { await page.close(); }
  });
  it.each([
    ['Chromium', chromium, process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH, false],
    ['WebKit', webkit, process.env.PLAYWRIGHT_WEBKIT_EXECUTABLE_PATH, true],
  ] as const)('leaves no ring or hover face after taps on node subscription actions, but keeps the keyboard ring in %s', async (_name, engine, executablePath, iosTap) => {
    const engineBrowser = await engine.launch({ headless: true, executablePath });
    try {
      const page = await engineBrowser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 }, hasTouch: true });
      await page.goto(origin + '/__sheet-focus?native-tabs&node-actions&node-sub');
      // Android focuses a tapped button; the iOS WebView does not.
      if (iosTap) await page.evaluate(() => document.addEventListener('mousedown', event => event.preventDefault(), true));
      await page.locator('.mn-seg', { hasText: 'Fixture sub' }).tap();
      const [refresh, more] = [0, 1].map(index => page.locator('.mn-sub-actions > button').nth(index));
      const look = (button: Locator) => button.evaluate(element => ({
        edge: getComputedStyle(element, '::before').borderTopColor, outline: getComputedStyle(element).outlineStyle,
        focused: element === document.activeElement, ring: element.matches(':focus-visible'),
      }));
      const resting = await look(more);
      await refresh.tap();
      // Chromium moves :hover onto a tapped target about 150 ms later.
      await page.waitForTimeout(350);
      expect(await look(refresh)).toMatchObject({ edge: resting.edge, ring: false });
      await more.tap();
      const sheet = page.getByRole('dialog');
      await expect.poll(() => sheet.evaluate(dialog => dialog.contains(document.activeElement))).toBe(true);
      expect(await page.evaluate(() => document.activeElement!.matches(':focus-visible'))).toBe(false);
      await sheet.getByRole('button', { name: 'Close', exact: true }).tap();
      await sheet.waitFor({ state: 'detached' });
      expect(await look(more)).toMatchObject({ edge: resting.edge, outline: 'none', ring: false });
      expect(await page.evaluate(() => document.querySelector(':focus-visible'))).toBeNull();
      await more.focus();
      await page.keyboard.press('Enter');
      await expect.poll(() => page.evaluate(() => document.activeElement!.matches('[role="dialog"] :focus-visible'))).toBe(true);
      await page.keyboard.press('Escape');
      await expect.poll(() => look(more)).toMatchObject({ outline: 'solid', focused: true, ring: true });
    } finally { await engineBrowser.close(); }
  }, 30_000);

  it('keeps localized node controls and modal Close in Web while UIKit owns tabs', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 740, height: 900 } });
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
      await close.waitFor();
      await page.evaluate(wide => (window as any).__nativeTabs.viewport(false, true, {
        ...wide, reservedRegions: [{ kind: 'division', x: 415, y: 0, width: 14, height: wide.height }],
      }), wide);
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1)?.pageAction);
      expect(await close.isVisible()).toBe(true);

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
      const draft = form.locator('#mnf-name');
      await draft.fill('Unsaved test node');
      await form.locator('.m-sheet-close').click();
      const confirm = page.getByRole('dialog', { name: 'Discard changes?' });
      await confirm.waitFor();
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction)).toBeUndefined();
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
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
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
      const perform = (id: string, kind: 'add' | 'more' | 'back' | 'commands') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      const traffic = await request('', 'add', 1);
      expect(await actions.locator('button').evaluateAll(buttons => buttons.map(button => button.dataset.iosPageAction))).toEqual(['add']);
      expect(await present(traffic.id)).toBe(true);
      expect(await actions.evaluate(slot => slot.getClientRects().length)).toBe(0);
      await perform(traffic.id, 'add');
      const form = page.getByRole('dialog', { name: 'New Rule' });
      await form.getByText('Traffic Routing', { exact: true }).waitFor();
      expect(await present(traffic.id)).toBe(false);
      await form.locator('.m-sheet-close').click();
      await form.waitFor({ state: 'detached' });

      const afterForm = await request(traffic.id);
      expect(await present(afterForm.id)).toBe(true);
      const dnsTab = page.locator('.mr-top').getByRole('tab', { name: /^DNS\b/ });
      const networksTab = page.getByRole('tab', { name: 'Networks 12', exact: true });
      const appsTab = page.getByRole('tab', { name: /^Apps\b/ });
      expect(await networksTab.evaluate(tab => tab.previousElementSibling?.querySelector('span')?.textContent)).toBe('DNS');
      expect(await appsTab.evaluate(tab => tab.previousElementSibling?.querySelector('span')?.textContent)).toBe('Networks');
      await dnsTab.click();
      const dns = await request(afterForm.id, 'add', 1);
      expect(await actions.isVisible()).toBe(false);
      expect(await present(afterForm.id)).toBe(false);
      expect(await present(dns.id)).toBe(true);
      expect(await page.locator('.mr-dns-tabs').getByRole('tab').count()).toBe(3);
      await perform(dns.id, 'add');
      await form.getByText('DNS Resolution', { exact: true }).waitFor();
      expect(await present(dns.id)).toBe(false);
      await form.locator('.m-sheet-close').click();
      await form.waitFor({ state: 'detached' });

      const afterDnsForm = await request(dns.id);
      expect(await present(afterDnsForm.id)).toBe(true);
      const workspace = page.locator('.mr-dns-tabs');
      let previousDnsAction = afterDnsForm.id;
      for (const [label, title] of [
        ['Servers', 'Add DNS Server'],
        ['Server Groups', 'Add DNS Server Group'],
      ]) {
        await workspace.getByRole('tab', { name: label, exact: true }).click();
        const nativeAdd = await request(previousDnsAction, 'add', 1);
        expect(nativeAdd.items[0]?.label).toBe(title);
        expect(await present(previousDnsAction)).toBe(false);
        await perform(previousDnsAction, 'add');
        expect(await page.getByRole('dialog').count()).toBe(0);
        expect(await present(nativeAdd.id)).toBe(true);
        await perform(nativeAdd.id, 'add');
        const editor = page.getByRole('dialog', { name: title, exact: true });
        if (label === 'Server Groups') {
          const addMember = editor.locator('#mdgf-add-member');
          await editor.getByRole('button', { name: 'Save', exact: true }).press('Enter');
          await editor.getByText('Add at least one member server', { exact: true }).waitFor();
          expect(await addMember.evaluate(element => {
            const hint = element.getAttribute('aria-describedby');
            return { focused: element.ownerDocument.activeElement === element,
              invalid: element.getAttribute('aria-invalid'),
              description: hint && element.ownerDocument.getElementById(hint)?.textContent };
          })).toEqual({ focused: true, invalid: 'true', description: 'Add at least one member server' });
        }
        await editor.locator('.m-sheet-close').click();
        await editor.waitFor({ state: 'detached' });
        previousDnsAction = (await request(nativeAdd.id, 'add', 1)).id;
        expect(await present(previousDnsAction)).toBe(true);
      }
      await workspace.getByRole('tab', { name: 'Rules', exact: true }).click();
      const dnsBack = await request(previousDnsAction, 'add', 1);
      expect(await present(previousDnsAction)).toBe(false);
      expect(await present(dnsBack.id)).toBe(true);
      const routingTab = page.locator('.mr-top').getByRole('tab', { name: /^Routing/ });
      await routingTab.click();
      const trafficHop = await request(dnsBack.id, 'add', 1);
      await dnsTab.click();
      const dnsHop = await request(trafficHop.id, 'add', 1);
      await routingTab.click();
      const trafficAgain = await request(dnsHop.id, 'add', 1);
      expect(await present(afterDnsForm.id)).toBe(false);
      await perform(afterDnsForm.id, 'add');
      expect(await form.count()).toBe(0);
      expect(await present(trafficAgain.id)).toBe(true);
      await perform(trafficAgain.id, 'add');
      await form.getByText('Traffic Routing', { exact: true }).waitFor();
      expect(await present(trafficAgain.id)).toBe(false);
      await form.locator('.m-sheet-close').click();
      await form.waitFor({ state: 'detached' });
      const afterTrafficForm = await request(trafficAgain.id);
      expect(await present(afterTrafficForm.id)).toBe(true);
      await page.getByRole('tab', { name: 'Apps' }).click();
      expect(await present(afterTrafficForm.id)).toBe(false);
      const appAdd = page.getByRole('button', { name: 'Add app', exact: true });
      const master = actions.locator('#mr-app-master');
      const appForm = page.getByRole('dialog', { name: 'Add Custom App', exact: true });
      const apps = await request(afterTrafficForm.id, 'commands', 1);
      expect(apps.items[0]?.kind).toBe('commands');
      expect(await appAdd.count()).toBe(0);
      expect(await master.getAttribute('aria-checked')).toBe('false');
      await perform(afterTrafficForm.id, 'add');
      expect(await appForm.count()).toBe(0);
      expect(await present(apps.id)).toBe(true);
      expect(await appAdd.count()).toBe(0);
      await perform(apps.id, 'commands');
      await master.waitFor();
      await appAdd.click();
      await appForm.waitFor();
      expect(await present(apps.id)).toBe(false);
      const help = appForm.locator('.m-info-trigger').first();
      const detail = page.locator('.m-info-layer');
      const formCloseButton = appForm.locator('button[data-ios-page-action="close"]');
      const duringHelp = await watchCoveredAction(formCloseButton, '.m-info-layer');
      await help.click();
      expect(await duringHelp.evaluate(probe => probe.frames)).toEqual([true, true]);
      const detailButton = detail.locator('.m-sheet-close');
      expect(await detail.getByRole('button', { name: 'Close', exact: true }).count()).toBe(1);
      expect(await formCloseButton.isVisible()).toBe(false);
      await detailButton.click();
      await detail.waitFor({ state: 'detached' });
      expect(await help.evaluate(button => button === document.activeElement)).toBe(true);
      await formCloseButton.click();
      await appForm.waitFor({ state: 'detached' });
      expect(await master.getAttribute('aria-checked')).toBe('false');

      const portrait = { width: 740, height: 900, keyboardVisibleBottom: 900, horizontalSizeClass: 'regular' };
      await page.setViewportSize({ width: portrait.width, height: portrait.height });
      await page.evaluate(portrait => (window as any).__nativeTabs.viewport(false, true, portrait), portrait);
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction?.placement === 'bottom-companion');
      // Pending UIKit handoff must not remove the Web action before ACK.
      expect(await appAdd.isVisible()).toBe(true);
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
      const afterApps = await request(afterDnsForm.id, 'add', 1);
      expect(await present(afterApps.id)).toBe(true);

      let previous = afterApps.id;
      for (const [name, formName] of [
        ['Servers', 'Add DNS Server'],
        ['Server Groups', 'Add DNS Server Group'],
      ]) {
        const tab = page.locator('.mr-dns-tabs').getByRole('tab', { name, exact: true });
        await tab.click();
        expect(await tab.getAttribute('aria-selected')).toBe('true');
        expect(await page.locator('.m-shell').getAttribute('data-navigation')).toBe('native');
        const single = await request(previous, 'add', 1);
        expect(single.items.map((item: { kind: string }) => item.kind)).toEqual(['add']);
        expect(await present(previous)).toBe(false);
        expect(await present(single.id)).toBe(true);
        await perform(single.id, 'add');
        const detailForm = page.getByRole('dialog', { name: formName, exact: true });
        await detailForm.waitFor();
        expect(await present(single.id)).toBe(false);
        if (name === 'Servers') {
          const nameInput = detailForm.locator('#mdsf-name');
          await nameInput.fill('DNS draft');
          expect(await nameInput.evaluate(el => el === document.activeElement)).toBe(true);
          await perform(single.id, 'add');
          expect(await nameInput.inputValue()).toBe('DNS draft');
        }
        await detailForm.locator('.m-sheet-close').click();
        if (name === 'Servers') {
          await page.getByRole('dialog', { name: 'Discard changes?' })
            .getByRole('button', { name: 'Discard', exact: true }).click();
        }
        await detailForm.waitFor({ state: 'detached' });
        const restored = await request(single.id, 'add', 1);
        expect(await present(restored.id)).toBe(true);
        expect(await tab.getAttribute('aria-selected')).toBe('true');
        previous = restored.id;
      }

      await dnsTab.waitFor();
      expect(await dnsTab.getAttribute('aria-selected')).toBe('true');
      await networksTab.click();
      const scenesAdd = actions.getByRole('button', { name: 'New Profile', exact: true });
      const scenesForm = page.getByRole('dialog', { name: 'New Network Profile', exact: true });
      await actions.locator('[data-ios-page-action="add"]').waitFor({ state: 'attached' });
      expect(await networksTab.getAttribute('aria-selected')).toBe('true');
      expect(await dnsTab.getAttribute('aria-selected')).toBe('false');
      expect(await page.locator('.m-shell').getAttribute('data-navigation')).toBe('native');
      expect(await page.locator('.mr-head[data-ios-page-layer]').count()).toBe(0);
      expect(await actions.locator('button').count()).toBe(1);
      const scenes = await request(previous, 'add', 1);
      expect(scenes.items).toEqual([{ kind: 'add', label: 'New Profile', disabled: false }]);
      expect(await scenesAdd.count()).toBe(0);
      expect(await present(scenes.id)).toBe(true);
      await page.getByText('Test network 12', { exact: true }).waitFor();
      const scroll = page.locator('.m-scroll');
      const scrollTop = await scroll.evaluate(el => {
        el.scrollTo({ top: 80, behavior: 'instant' });
        return el.scrollTop;
      });
      expect(scrollTop).toBeGreaterThan(0);
      await perform(scenes.id, 'add');
      await scenesForm.waitFor();
      expect(await present(scenes.id)).toBe(false);
      await scenesForm.locator('.m-sheet-close').click();
      await scenesForm.waitFor({ state: 'detached' });
      const restoredScenes = await request(scenes.id, 'add', 1);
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
  it('uses one native resource launcher and restores the original Web buttons outside the native layout', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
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
      const perform = (id: string, kind: 'commands') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      const panel = page.locator('.m-native-commands-panel:has(.rc-floating-actions)');
      const actions = await request('commands');
      expect(actions.items).toHaveLength(1);
      expect(await catalog.isVisible() && await url.isVisible()).toBe(true);
      expect(await present(actions.id)).toBe(true);
      await pair.waitFor({ state: 'detached' });
      await panel.waitFor({ state: 'attached' });
      expect(await panel.getAttribute('data-expanded')).toBe('false');
      expect(await page.locator('.rc-toolbar').evaluate(el => el.getBoundingClientRect().height)).toBeLessThan(fallbackHeight);
      expect(await gear.isVisible()).toBe(true);

      let current = actions;
      for (const title of ['Resource Library', 'URL Download']) {
        await expect.poll(() => panel.getAttribute('data-expanded')).toBe('false');
        await perform(current.id, 'commands');
        await panel.waitFor();
        for (const name of ['Resource Library', 'URL Download']) {
          const entry = panel.getByRole('button', { name, exact: true });
          expect(await entry.isVisible()).toBe(true);
          expect(await page.getByRole('button', { name, exact: true }).count()).toBe(1);
        }
        // The labelled maintenance actions fill their columns; only the page's own icon buttons are narrow.
        const widths = await panel.locator('.rc-action').evaluateAll(buttons => buttons.map(button => (button as HTMLElement).offsetWidth));
        expect(widths).toHaveLength(4);
        expect(new Set(widths).size).toBe(1);
        await panel.getByRole('button', { name: title, exact: true }).click();
        const form = page.getByRole('dialog', { name: title, exact: true });
        await form.waitFor();
        await panel.waitFor({ state: 'hidden' });
        expect(await present(current.id)).toBe(false);
        await form.locator('.m-sheet-close').click();
        await form.waitFor({ state: 'detached' });
        current = await request('commands', current.id);
        expect(await present(current.id)).toBe(true);
        await pair.waitFor({ state: 'detached' });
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
      const rotated = await request('commands', current.id);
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
  it('keeps log paging owned through page turns and hands it back when the native slot changes', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&connection-actions');
      page.setDefaultTimeout(5_000);
      const pager = page.locator('[data-ios-page-action-part="logs"]');
      const more = page.getByRole('button', { name: 'Connection actions' });
      const status = page.locator('section [aria-live="polite"]');
      const go = (segment: string) => page.getByRole('button', { name: segment, exact: true }).click();
      const side = (height: number) => page.evaluate(height => (window as any).__nativeTabs.viewport(false, true, {
        verticalBarSide: 'right', verticalBarLayout: { frame: { x: 310, y: 64, width: 80, height } },
      }), height);
      const request = (kinds: string, after?: string, pageValue?: string) => page.waitForFunction(({ kinds, after, pageValue }) => {
        const action = (window as any).__nativeTabs.calls.at(-1)?.pageAction;
        return action && action.id !== after && action.items.map((item: { kind: string }) => item.kind).join(',') === kinds &&
          (!pageValue || action.items.some((item: { value?: string }) => item.value === pageValue)) && action;
      }, { kinds, after, pageValue }).then(handle => handle.jsonValue());
      const present = (id: string) => page.evaluate(id => window.__polarisIosPageAction?.present(id), id);
      const perform = (id: string, kind: 'more' | 'next' | 'previous' | 'collapse') => page.evaluate(
        ({ id, kind }) => window.__polarisIosPageAction?.perform(id, kind), { id, kind },
      );
      await go('Logs');
      await side(143);
      const compact = await request('more');
      expect(await present(compact.id)).toBe(true);
      expect(await pager.isVisible()).toBe(true);
      expect(await more.isVisible()).toBe(false);
      await side(780);
      const first = await request('more,next,previous', compact.id);
      expect(first.items).toEqual([
        { kind: 'more', label: 'Connection actions', disabled: false },
        { kind: 'next', label: 'Next page', disabled: false, value: 'Page 1 of 3' },
        { kind: 'previous', label: 'Previous page', disabled: true, value: 'Page 1 of 3' },
      ]);
      expect(await present(first.id)).toBe(true);
      expect(await present(compact.id)).toBe(false);
      await page.evaluate(id => window.__polarisIosPageAction?.clear(id), compact.id);
      expect(await more.count() + await pager.evaluate(el => el.getClientRects().length)).toBe(0);
      expect(await status.textContent()).toBe('Page 1 of 3');
      await perform(first.id, 'previous');
      expect(await status.textContent()).toBe('Page 1 of 3');
      await perform(first.id, 'next');
      const second = await request('more,next,previous', undefined, 'Page 2 of 3');
      expect(second.id).toBe(first.id);
      expect(second.items.slice(1).map((item: { disabled: boolean; value: string }) => [item.disabled, item.value]))
        .toEqual([[false, 'Page 2 of 3'], [false, 'Page 2 of 3']]);
      expect(await pager.isVisible()).toBe(false);
      await perform(second.id, 'next');
      const third = await request('more,next,previous', undefined, 'Page 3 of 3');
      expect(third.id).toBe(first.id);
      expect(third.items[1]).toMatchObject({ disabled: true, value: 'Page 3 of 3' });
      await perform(third.id, 'next');
      expect(await status.textContent()).toBe('Page 3 of 3');
      expect(await pager.isVisible()).toBe(false);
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
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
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
      const reportSystemTheme = (theme?: 'light' | 'dark') => page.evaluate(value => {
        window.__polarisIosSystemTheme = value;
        window.dispatchEvent(new Event('polaris-ios-system-theme-change'));
      }, theme);
      await page.emulateMedia({ colorScheme: 'dark' });
      await reportSystemTheme('light');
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
      // The native scene can change while the WebView still reports light.
      await page.emulateMedia({ colorScheme: 'light' });
      await reportSystemTheme('dark');
      await checkTheme('system', 'dark');
      await page.evaluate(() => (window as any).__nativeTabs.theme('dark'));
      await reportSystemTheme('light');
      await checkTheme('dark', 'dark');
      await page.emulateMedia({ colorScheme: 'dark' });
      await page.evaluate(() => (window as any).__nativeTabs.theme('system'));
      await checkTheme('system', 'light');
      await reportSystemTheme();
      await checkTheme('system', 'dark');
      await page.evaluate(() => (window as any).__nativeTabs.theme('light'));
      await reportSystemTheme('dark');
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
      await presentation(true, 'settings');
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
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1).locked)).toBe(true);
      await page.evaluate(() => (window as any).__nativeTabs.intent('home'));
      expect(await active.textContent()).toBe('settings');
      await page.getByRole('button', { name: 'Unlock fixture' }).click();
      await presentation(true, 'settings');
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.at(-1).locked)).toBe(false);
      await page.evaluate(() => (window as any).__nativeTabs.language());
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.items[0].title === '首页');
      await page.evaluate(() => (window as any).__nativeTabs.unavailable());
      await web.waitFor();
      expect(await web.getByRole('button', { name: '设置', exact: true }).getAttribute('aria-current')).toBe('page');
      expect(await web.locator('button').count()).toBe(5);
      await page.evaluate(() => (window as any).__nativeTabs.theme('system'));
      await page.waitForFunction(() => document.documentElement.dataset.theme === 'dark');
      await web.getByRole('button', { name: '首页' }).click();
      await expect.poll(() => active.textContent()).toBe('home');
    } finally { await page.close(); }
  }, 30_000);
  it.each([{ width: 920, height: 412, inset: 24 }, { width: 390, height: 780, inset: 48 }])(
    'keeps the Android dropdown scrollport above a $inset px system navigation strip',
    async ({ width, height, inset }) => {
      const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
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
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 920, height: 320 }, hasTouch: true });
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
  it('measures Android book rule tracks inside an opposite-edge safe inset', async () => {
    const width = 920, height = 680;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
    page.setDefaultTimeout(4000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout&rule-actions');
      await page.locator('.mr-screen[data-rules-view]').waitFor();
      await page.evaluate(({ width, height }) => {
        document.documentElement.style.setProperty('--safe-l', '16px');
        document.documentElement.style.setProperty('--safe-r', '28px');
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width, height, left: 16, right: 28, verticalBarSide: 'unspecified',
          reservedRegions: [{ kind: 'division', orientation: 'vertical', x: 452, y: 0, width: 16, height }],
        } };
        (window as unknown as { __installPaneLayout(): void }).__installPaneLayout();
      }, { width, height });
      const frame = page.locator('.m-page[data-book-tracks]');
      await frame.waitFor();
      const geometry = await frame.evaluate(el => {
        const css = getComputedStyle(el);
        const tokens = ['--book-track-start', '--book-track-gap', '--book-track-end']
          .map(token => parseFloat(css.getPropertyValue(token)));
        const bounds = el.getBoundingClientRect();
        return { left: parseFloat(css.paddingLeft), right: parseFloat(css.paddingRight),
          tracks: tokens.reduce((total, value) => total + value, 0), width: bounds.width,
          leftTrackEnd: bounds.left + parseFloat(css.paddingLeft) + tokens[0],
          rightTrackStart: bounds.left + parseFloat(css.paddingLeft) + tokens[0] + tokens[1] };
      });
      expect([geometry.left, geometry.right]).toEqual([12, 40]);
      expect(geometry.tracks + geometry.left + geometry.right).toBeCloseTo(geometry.width, 0);
      expect(geometry.leftTrackEnd).toBeLessThanOrEqual(452);
      expect(geometry.rightTrackStart).toBeGreaterThanOrEqual(468);
    } finally { await page.close(); }
  }, 15_000);

  it.each([0, 16])('anchors an independent Android picker in the clicked book pane with a %ipx crease', async gap => {
    const width = 1080, height = 792;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout&delayed-backdrop&picker-trigger-pane');
      const trigger = page.getByRole('combobox', { name: 'Theme test choice' });
      await trigger.waitFor();
      await page.evaluate(({ width, height, gap }) => {
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width, height, portraitBottomSide: 'left', verticalBarSide: 'unspecified',
          reservedRegions: [360, 720].map(x => ({ kind: 'division', orientation: 'vertical', x: x - gap / 2, y: 0, width: gap, height })),
        } };
        (window as unknown as { __installPaneLayout(): void }).__installPaneLayout();
      }, { width, height, gap });
      await page.locator('html[data-fold-posture="book"][data-mobile-navigation-rail="left"]').waitFor();
      await trigger.evaluate(el => Object.assign(el.style, { position: 'fixed', top: '100px', right: '12px' }));
      expect((await trigger.boundingBox())!.x).toBeGreaterThan(720 + gap / 2);
      await trigger.click();
      const panel = page.locator('.m-select-panel');
      await panel.waitFor();
      const box = (await panel.boundingBox())!;
      expect(box.x).toBe(720 + gap / 2);
      expect(await panel.getAttribute('data-book-opener-pane')).not.toBeNull();
      expect(box.x + box.width).toBe(width);
      expect(box.y + box.height).toBe(height);
      const selected = panel.getByRole('option', { selected: true });
      await selected.and(page.locator(':focus')).waitFor();
      expect(await selected.evaluate(el => {
        const r = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      })).toBe(true);
      await page.keyboard.press('Escape');
      await panel.waitFor({ state: 'hidden' });
      await trigger.and(page.locator(':focus')).waitFor();
      expect(await trigger.getAttribute('aria-expanded')).toBe('false');
    } finally { await page.close(); }
  }, 15_000);

  it('closes the book placement picker and restores the insertion field when its last target disappears', async () => {
    const width=1080,height=792;
    const page=await browser.newPage({ reducedMotion: 'reduce', viewport:{width,height},hasTouch:true});
    page.setDefaultTimeout(4200);
    try {
      await page.goto(origin+'/__sheet-focus?native-tabs&android-theme&pane-layout&rule-actions&picker-trigger-pane&rule-placement-target');
      await page.locator('.mr-screen[data-rules-view]').waitFor();
      await page.evaluate(async ({width,height})=>{
        const v=window as any;
        await v.__nativeTabs.language('zh-CN');
        window.__polarisAndroidViewport={sequence:1,value:{width,height,verticalBarSide:'unspecified',reservedRegions:[392,753].map(x=>({kind:'division',orientation:'vertical',x,y:0,width:10,height}))}};
        v.__installPaneLayout();
        v.__setPlacementTarget(true);
      },{width,height});
      await page.locator('html[data-fold-posture="book"]').waitFor();
      const add=page.getByRole('button',{name:zhCN.rules.addNew,exact:true}).filter({visible:true});
      await add.first().tap();
      const name=page.locator('#mrf-name');
      await name.fill('Draft pending placement');
      await page.locator('[data-rule-placement] .mr-sel-trigger').press('Enter');
      await page.getByRole('option',{name:'插在某条规则之前',exact:true}).click();
      const anchor=page.locator('[data-rule-placement-anchor] .mr-sel-trigger');
      const panel=page.locator('.mr-sheet:has(> .mr-sel-list):visible');
      await anchor.press('Enter');
      await panel.waitFor();
      const trigger=(await anchor.boundingBox())!, picker=(await panel.boundingBox())!;
      expect(trigger.x + trigger.width / 2).toBeLessThan(392);
      expect([picker.x, picker.width]).toEqual([0, 392]);
      await page.keyboard.press('Escape');
      await anchor.and(page.locator(':focus')).waitFor();
      await anchor.press('Enter');await panel.waitFor();
      await page.evaluate(()=> (window as any).__setPlacementTarget(false));
      await anchor.waitFor({state:'detached'});
      await panel.waitFor({state:'hidden'});
      const mode=page.locator('[data-rule-placement] .mr-sel-trigger');
      await mode.and(page.locator(':focus')).waitFor();
      expect(await name.inputValue()).toBe('Draft pending placement');
      await page.evaluate(()=> (window as any).__setPlacementTarget(true));
      await anchor.waitFor();
      expect(await panel.count()).toBe(0);
      expect(await page.evaluate(()=> (window as any).__placementWrites)).toEqual([]);
    } finally { await page.close(); }
  },15000);
  it('keeps each DNS grouped picker in its real Android book pane, with no opener fallback', async () => {
    const width = 1080, height = 792, cuts = [454, 756];
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
    page.setDefaultTimeout(3500);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout&picker-trigger-pane&dns-picker-book');
      const picker = (id: string) => page.locator(`[data-setting="${id}"] [aria-haspopup=listbox]`);
      const defaults = picker('dns-default-action'), fallback = picker('dns-real-query-fallback');
      await defaults.waitFor();
      await page.evaluate(({ width, height, cuts }) => {
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width, height, verticalBarSide: 'unspecified',
          reservedRegions: cuts.map(x => ({ kind: 'division', orientation: 'vertical', x, y: 0, width: 0, height })),
        } };
        (window as unknown as { __installPaneLayout(): void }).__installPaneLayout();
      }, { width, height, cuts });
      const panel = page.locator('.mr-sheet:has(> .mr-sel-list):visible');
      await fallback.evaluate(el => Object.assign(el.style, { position: "fixed", top: "100px", right: "12px" }));
      await page.locator('html[data-fold-posture="book"][data-mobile-navigation-rail="left"]').waitFor();
      for (const [trigger, left, right, keyboard] of [[defaults, 0, cuts[0], false], [fallback, cuts[1], width, true]] as const) {
        const button = (await trigger.boundingBox())!;
        expect(button.x + button.width / 2).toBeGreaterThan(left);
        expect(button.x + button.width / 2).toBeLessThan(right);
        if (keyboard) await trigger.press('Enter'); else await trigger.tap();
        await expect.poll(async () => {
          const box = (await panel.boundingBox())!;
          return [box.x, box.x + box.width, box.y + box.height];
        }).toEqual([left, right, height]);
        expect(await panel.getAttribute('data-book-opener-pane')).not.toBeNull();
        const selected = panel.getByRole('option', { selected: true }).and(page.locator(':focus'));
        await selected.waitFor();
        expect(await selected.evaluate(el => {
          const r = el.getBoundingClientRect();
          return el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
        })).toBe(true);
        await selected.press('Escape');
        await trigger.and(page.locator(':focus')).waitFor();
        expect(await trigger.getAttribute('aria-expanded')).toBe('false');
      }
      // Keep the same open selector while its live field moves from a single
      // software window into the right pane of a restored unequal book layout.
      async function resize(book: boolean): Promise<void> {
        const w = book ? width : 390, h = book ? height : 690;
        await page.setViewportSize({ width: w, height: h });
        await page.evaluate(({ w, h, cuts }) => {
          const sequence = (window.__polarisAndroidViewport?.sequence ?? 0) + 1;
          window.__polarisAndroidViewport = { sequence, value: {
            width: w, height: h, verticalBarSide: 'unspecified', multiWindow: cuts.length === 0,
            reservedRegions: cuts.map(x => ({ kind: 'division', orientation: 'vertical', x, y: 0, width: 0, height: h })),
          } };
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
        }, { w, h, cuts: book ? cuts : [] });
      }
      await resize(false);
      await page.locator('html[data-android-multi-window]:not([data-fold-posture])').waitFor({ state: 'attached' });
      await fallback.tap();
      await expect.poll(async () => Math.round((await panel.boundingBox())!.width)).toBe(390);
      await resize(true);
      await expect.poll(async () => {
        const box = (await panel.boundingBox())!;
        return [box.x, box.x + box.width];
      }).toEqual([cuts[1], width]);
      await panel.getByRole('option', { selected: true }).and(page.locator(':focus')).waitFor();
      await page.keyboard.press('Escape');
      await fallback.and(page.locator(':focus')).waitFor();
      expect(await fallback.getAttribute('aria-expanded')).toBe('false');
      await page.evaluate(() => (window as unknown as { __nativeTabs: { openUnanchored(): void } }).__nativeTabs.openUnanchored());
      await panel.waitFor();
      expect(await panel.getAttribute('data-book-opener-pane')).toBeNull();
      expect((await panel.boundingBox())!.x).toBe(0);
      expect(await page.evaluate(() => (window as unknown as { __nativeTabs: { dnsWrites?: number } }).__nativeTabs.dnsWrites ?? 0)).toBe(0);
    } finally { await page.close(); }
  }, 15_000);

  it.each(['book', 'book-editor', 'split', 'split-inset'] as const)('covers the Android %s rail without moving the page or painting a separate footer', async (posture) => {
    const book = posture === 'book' || posture === 'book-editor';
    const editor = posture === 'book-editor';
    const width = book ? 920 : 620;
    const height = book ? 680 : 360;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
    try {
      page.setDefaultTimeout(3000);
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout' +
        (posture === 'book' ? '&short-pane-sheet' : ''));
      await page.getByRole('button', { name: 'Open tab-blocking form' }).waitFor();
      await page.evaluate(({ width, height, posture, book }) => {
        document.documentElement.style.setProperty('--safe-b', '24px');
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width, height, bottom: 24, portraitBottomSide: 'right',
          left: posture === 'split-inset' ? 12 : 0, right: posture === 'split-inset' ? 20 : 0,
          verticalBarSide: 'unspecified', multiWindow: !book,
          reservedRegions: book ? [{ kind: 'division', orientation: 'vertical', x: 452, y: 0, width: 16, height }] : [],
        } };
        (window as unknown as { __installPaneLayout(): void }).__installPaneLayout();
      }, { width, height, posture, book });
      await page.locator('html[data-mobile-navigation-rail]').waitFor();
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      const before = await page.locator('.m-screen-viewport').boundingBox();
      const scroll = page.locator('.m-scroll');
      const offset = await scroll.evaluate(el => {
        el.scrollTo({ top: 10, behavior: 'instant' });
        return el.scrollTop;
      });
      expect(offset).toBe(10);
      await page.getByRole('button', { name: 'Open tab-blocking form' }).click();
      const panel = page.locator(editor ? '.m-form-panel[data-book-editor-sheet]' : '.m-form-panel[data-pane-sheet-overlay]');
      await panel.waitFor();
      const box = (await panel.boundingBox())!;
      expect(box.x).toBe(posture === 'split-inset' ? 12 : 0);
      expect(box.x + box.width).toBe(posture === 'book' ? 452 : posture === 'split-inset' ? width - 20 : width);
      expect(box.y + box.height).toBeCloseTo(height, 0);
      expect(await page.locator('.m-screen-viewport').boundingBox()).toEqual(before);
      expect(await scroll.evaluate(el => el.scrollTop)).toBe(offset);
      const paint = await panel.evaluate(el => {
        const scrim = el.parentElement!.querySelector('.m-form-scrim')!;
        const panel = el.getBoundingClientRect();
        const nav = document.querySelector('.m-nav-tabs')!.getBoundingClientRect();
        const hit = document.elementFromPoint(nav.left + nav.width / 2, nav.bottom - 12);
        const footer = el.querySelector('.m-form-foot button:last-of-type')!.getBoundingClientRect();
        return { strip: getComputedStyle(scrim, '::after').height,
          coversRail: el.contains(hit), footerClearsInset: footer.bottom <= panel.bottom - 24,
          paintToEdge: el.contains(document.elementFromPoint(panel.left + panel.width / 2, panel.bottom - 1)) };
      });
      if (editor) {
        expect(paint.strip).toBe('0px');
        expect(paint.footerClearsInset).toBe(true);
        const field = panel.getByRole('textbox', { name: 'Native tabs text' });
        await field.fill('Draft survives');
        expect(await field.inputValue()).toBe('Draft survives');
        expect(await panel.getByRole('button', {name:'Save', exact:true}).isVisible()).toBe(true);
      } else {
        expect(paint).toEqual({ strip: '0px', coversRail: true, footerClearsInset: true, paintToEdge: true });
      }
      await panel.getByRole('button', { name: 'Close native tabs form' }).click();
      await panel.waitFor({ state: 'detached' });
      expect(await page.locator('.m-screen-viewport').boundingBox()).toEqual(before);
      expect(await scroll.evaluate(el => el.scrollTop)).toBe(offset);
      expect(await page.locator('.m-nav-tabs').isVisible()).toBe(true);
    } finally { await page.close(); }
  }, 15_000);
  it.each([['left', 'ltr'], ['right', 'rtl']] as const)(
    'keeps Android pane content clear of the physical %s rail while a landscape sheet owns focus (%s)',
    async (side, dir) => {
      const width = 844, height = 390, left = 30, right = 46;
      const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
      try {
        await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout');
        const open = page.getByRole('button', { name: 'Open tab-blocking form' });
        await open.waitFor();
        await page.evaluate(({ width, height, left, right, side, dir }) => {
          const root = document.documentElement;
          root.dir = dir;
          root.style.setProperty('--safe-l', left + 'px');
          root.style.setProperty('--safe-r', right + 'px');
          root.style.setProperty('--safe-b', '24px');
          window.__polarisAndroidViewport = { sequence: 1, value: {
            width, height, left, right, portraitBottomSide: side,
            verticalBarSide: 'unspecified', reservedRegions: [],
          } };
          (window as unknown as { __installPaneLayout(): void }).__installPaneLayout();
        }, { width, height, left, right, side, dir });
        await page.locator(`html[data-mobile-navigation-rail="${side}"]`).waitFor({ state: 'attached' });
        const viewport = page.locator('.m-screen-viewport');
        const before = await viewport.boundingBox();
        await open.click();
        const panel = page.locator('.m-form-panel[data-bottom-rail-sheet]');
        await panel.waitFor();
        await expect.poll(() => panel.evaluate(el => {
          const rect = el.getBoundingClientRect();
          const rail = document.querySelector('.m-dock > .m-nav')!.getBoundingClientRect();
          const viewport = el.ownerDocument.querySelector('.m-shell > .m-screen-viewport')!.getBoundingClientRect();
          const after = el.ownerDocument.querySelector('.m-form-scrim[data-full-window-scrim]');
          return { left: rect.left, right: rect.right, railLeft: rail.left, railRight: rail.right,
            viewportLeft: viewport.left, viewportWidth: viewport.width, fullScrim: Boolean(after) };
        })).toMatchObject({ viewportLeft: before!.x, viewportWidth: before!.width, fullScrim: true });
        const p = (await panel.boundingBox())!;
        const rail = (await page.locator('.m-dock > .m-nav').boundingBox())!;
        // The card itself covers the gesture area; no separate strip continues it.
        expect(p.y + p.height).toBeCloseTo(height, 0);
        expect(p.x).toBeGreaterThanOrEqual(left);
        expect(p.x + p.width).toBeLessThanOrEqual(width - right);
        if (side === 'left') expect(p.x).toBeGreaterThanOrEqual(rail.x + rail.width);
        else expect(p.x + p.width).toBeLessThanOrEqual(rail.x);
        await panel.getByRole('button', { name: 'Close native tabs form' }).click();
        await panel.waitFor({ state: 'detached' });
        expect(await viewport.boundingBox()).toEqual(before);
      } finally { await page.close(); }
    }, 15_000,
  );
  it('keeps the five Android tabs and their action reachable in a short split or book', async () => {
    const width = 936, height = 285;
    const page = await browser.newPage({ viewport: { width, height }, hasTouch: true });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&node-actions&pane-layout&no-pending');
      await page.locator('.m-nav').waitFor();
      await page.evaluate(() => (window as any).__installPaneLayout());
      for (const book of [false, true]) {
        await page.evaluate(({ width, height, book }) => {
          document.documentElement.style.setProperty('--safe-b', '24px');
          window.__polarisAndroidViewport = { sequence: book ? 2 : 1, value: {
            width, height, bottom: 24, multiWindow: !book, portraitBottomSide: 'right', verticalBarSide: 'unspecified',
            reservedRegions: book ? [{ kind: 'division', orientation: 'vertical', x: 460, y: 0, width: 16, height }] : [],
          } };
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
        }, { width, height, book });
        await page.locator(`html[data-mobile-navigation-rail="${book ? 'left' : 'right'}"] .m-nav-tabs`).waitFor();
        await expect.poll(() => page.locator('.m-nav-item, .m-dock .floating-actions-trigger').evaluateAll(
          items => items.filter(el => {
            const r = el.getBoundingClientRect();
            return r.bottom <= innerHeight - 24 && el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
          }).length,
        )).toBe(6);
      }
    } finally { await page.close(); }
  });
  it('draws one capsule for a phone UIKit leaves alone, at the bottom and on the side', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 440, height: 956 }, hasTouch: true });
    page.setDefaultTimeout(4_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&unsupported&node-actions&pane-layout&no-pending');
      await page.waitForFunction(() => Boolean((window as any).__nativeTabs));
      await page.evaluate(() => (window as any).__installPaneLayout());
      const publish = (value: { width: number; height: number; bottom: number; left?: number; right?: number; portraitBottomSide?: string }) =>
        page.evaluate(value => {
          const root = document.documentElement;
          root.dataset.iosLayoutSource = 'uikit-viewport';
          root.dataset.iosVerticalSizeClass = value.width > value.height ? 'compact' : 'regular';
          for (const edge of ['left', 'right', 'bottom'] as const) root.style.setProperty(`--safe-${edge[0]}`, `${value[edge] ?? 0}px`);
          (window as any).__nativeTabs.viewport(false, true, {
            ...value, keyboardVisibleBottom: value.height, verticalBarSide: 'unspecified', reservedRegions: [] });
        }, value);
      const capsule = async (selector: string) => {
        const bar = (await page.locator(selector).boundingBox())!;
        return { bar, action: (await page.locator('.floating-actions-trigger').boundingBox())! };
      };

      await publish({ width: 440, height: 956, bottom: 34 });
      await page.locator('.m-dock[data-action-compact-bottom] .floating-actions-trigger').waitFor();
      const low = await capsule('.m-dock > .m-nav');
      expect([low.action.height, low.action.y]).toEqual([low.bar.height, low.bar.y]);
      const view = (await page.locator('.m-screen-viewport').boundingBox())!;
      expect(view.y + view.height).toBe(956);
      expect(low.bar.y + low.bar.height).toBe(956 - 22);

      await page.setViewportSize({ width: 956, height: 440 });
      await publish({ width: 956, height: 440, bottom: 21, left: 62, right: 62, portraitBottomSide: 'right' });
      await page.locator('.m-dock[data-action-rail-layout] .floating-actions-trigger').waitFor();
      const side = await capsule('.m-nav-tabs');
      expect(side.bar).toMatchObject({ x: 956 - 16 - 48, width: 48 });
      expect([side.action.width, side.action.x]).toEqual([side.bar.width, side.bar.x]);

      await page.locator('.floating-actions-trigger').click();
      await page.locator('.floating-actions-panel .mn-act-add').click();
      const sheet = page.locator('.mn-sheet[data-bottom-rail-sheet]');
      await sheet.waitFor();
      const card = (await sheet.boundingBox())!;
      expect(card.y + card.height).toBeCloseTo(440, 0);
      expect(card.x + card.width).toBeLessThan(side.bar.x);
      expect(card.x + card.width / 2).toBeCloseTo(956 / 2, 0);
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.some((call: { visible: boolean }) => call.visible))).toBe(false);
    } finally { await page.close(); }
  }, 20_000);
  it('hides the page from the first sign of a turn until its layout rests', async () => {
    const page = await browser.newPage({ isMobile: true, viewport: { width: 412, height: 915 } });
    try {
      await page.goto(origin + '/__sheet-focus');
      const turning = () => page.evaluate(() => document.documentElement.hasAttribute('data-turning'));
      const report = (aspect: number) => page.evaluate(aspect => {
        (window as any).__polarisAndroidViewport = { value: { windowAspectRatio: aspect }, sequence: 1 };
        window.dispatchEvent(new Event('polaris-android-viewport-change'));
        return document.documentElement.hasAttribute('data-turning');
      }, aspect);
      await page.addScriptTag({ type: 'module', content: "import { installTurnCover } from '/src/mobile/turn-cover.ts'; installTurnCover(); window.__covered = true;" });
      await page.waitForFunction('window.__covered');
      expect(await report(412 / 915)).toBe(false);
      expect(await report(915 / 412)).toBe(true);
      await page.setViewportSize({ width: 915, height: 412 });
      await expect.poll(turning).toBe(false);
      // A keyboard or a split changes the size alone.
      await page.evaluate(() => window.dispatchEvent(new Event('resize')));
      expect(await turning()).toBe(false);
    } finally { await page.close(); }
  });
  it('keeps one in-card Close for the full-width Duo pane sheet while UIKit owns tabs', async () => {
    const height = 626;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 520, height } });
    page.setDefaultTimeout(3_000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&pane-layout');
      const open = page.getByRole('button', { name: 'Open tab-blocking form' });
      await open.waitFor();
      await page.evaluate(({ width, height }) => {
        const root = document.documentElement;
        root.dataset.iosLayoutSource = 'uikit-viewport';
        root.dataset.iosVerticalBarSide = 'left';
        (window as any).__nativeTabs.viewport(false, true, {
          width, height, keyboardVisibleBottom: height, top: 18, bottom: 12,
          windowAspectRatio: width / height, verticalBarSide: 'left',
          verticalBarLayout: { frame: { x: 0, y: 8, width: 56, height: 610 } },
        });
        (window as any).__installPaneLayout();
      }, { width: 520, height });
      await page.locator('.m-shell[data-navigation="native"]').waitFor();
      await page.locator('html[data-ios-native-bar][data-mobile-navigation-rail="left"]').waitFor({ state: 'attached' });
      await open.click();
      const panel = page.locator('.m-form-panel[data-pane-sheet-overlay]');
      const close = panel.locator('button[data-ios-page-action="close"]');
      await close.waitFor();
      const read = () => page.evaluate(() => (window as any).__nativeTabs.calls.at(-1)?.pageAction);
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.at(-1)?.visible === false);
      expect(await read()).toBeUndefined();
      const box = (await panel.boundingBox())!;
      expect(box.x).toBe(0);
      expect(box.width).toBe(520);
      expect(box.y).toBeGreaterThanOrEqual(626 * 0.14);
      expect(await panel.evaluate(el => [getComputedStyle(el).borderTopLeftRadius, getComputedStyle(el).borderBottomLeftRadius])).toEqual(['14px', '0px']);
      expect(box.y + box.height).toBeCloseTo(height, 0);
      expect(await close.count()).toBe(1);
      expect(await close.getAttribute('data-mobile-close')).toBe('');
      expect(await close.getAttribute('data-ios-page-action-native')).toBeNull();
      expect(await close.evaluate(el => getComputedStyle(el).backdropFilter)).toBe('blur(12px) saturate(1.15)');
      await close.click();
      await panel.waitFor({ state: 'detached' });
      await expect.poll(async () => await read()).toBeUndefined();
    } finally { await page.close(); }
  }, 15_000);
  it('slides a closed sheet out without keeping its dialog, then removes it', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    page.setDefaultTimeout(5000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout');
      await page.getByRole('button', { name: 'Open tab-blocking form' }).click();
      const panel = page.locator('.m-form-panel');
      const moving = () => panel.evaluate(el => el.getAnimations().some(a => a.playState === 'running'));
      await expect.poll(moving).toBe(false);
      const rest = (await panel.boundingBox())!;
      expect(rest.y + rest.height).toBeCloseTo(844, 0);
      const left = await page.evaluate(async () => {
        document.querySelector<HTMLElement>('.m-form-x')!.click();
        await new Promise(resolve => setTimeout(resolve));
        const old = document.querySelector<HTMLElement>('.m-form-panel')!;
        return { inert: old.closest('[inert]') !== null, moving: old.getAnimations().length > 0, dialogs: document.querySelectorAll('[role="dialog"]').length };
      });
      expect(left).toEqual({ inert: true, moving: true, dialogs: 0 });
      await expect.poll(() => panel.count()).toBe(0);
    } finally { await page.close(); }
  }, 15_000);

  it.each(['android', 'ios'] as const)('keeps the %s tabletop editor above the hinge and its chooser, confirmation and details below', async platform => {
    const width = 780, height = 720, topEdge = 410, lowerEdge = 422, iosBottomInset = 12;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
    page.setDefaultTimeout(5000);
    try {
      const android = platform === 'android';
      await page.goto(origin + '/__sheet-focus?native-tabs&pane-layout&tabletop-sheet-test' +
        (android ? '&android-theme&tabletop-dock' : ''));
      const scroller = page.locator('.m-scroll');
      const open = page.getByRole('button', { name: 'Open tab-blocking form' });
      await open.waitFor();
      const report = async (keyboardVisibleBottom: number, initial = false) => page.evaluate(({ android, width, height, topEdge, lowerEdge, keyboardVisibleBottom, initial, iosBottomInset }) => {
        const value = { width, height, keyboardVisibleBottom, top: 0, bottom: iosBottomInset, verticalBarSide: 'unspecified' as const,
          reservedRegions: [{ kind: 'division' as const, orientation: 'horizontal' as const, x: 0, y: topEdge, width, height: lowerEdge - topEdge }] };
        if (android) {
          document.documentElement.style.setProperty('--safe-b', '24px');
          const old = window.__polarisAndroidViewport?.sequence ?? 0;
          window.__polarisAndroidViewport = { sequence: old + 1, value: { ...value, bottom: 24 } };
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
        } else {
          document.documentElement.dataset.iosLayoutSource = 'uikit-viewport';
          (window as any).__nativeTabs.viewport(false, true, value);
        }
        if (initial) (window as any).__installPaneLayout();
      }, { android, width, height, topEdge, lowerEdge, keyboardVisibleBottom, initial, iosBottomInset });
      await report(height, true);
      await page.locator('html[data-fold-posture="tabletop"]').waitFor({ state: 'attached' });
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      if (android) {
        const dock = page.locator('.m-dock[data-action-lower-dock]');
        await dock.waitFor();
        expect(await dock.evaluate(el => getComputedStyle(el).paddingBottom)).toBe('24px');
        const capsule = await dock.locator('.m-nav').boundingBox();
        expect(capsule).not.toBeNull();
        expect(capsule!.y).toBeGreaterThanOrEqual(lowerEdge);
        expect(capsule!.y + capsule!.height).toBeLessThanOrEqual(height - 24);
      }
      const offset = await scroller.evaluate(el => {
        el.scrollTo({ top: 10, behavior: 'instant' });
        return el.scrollTop;
      });
      expect(offset).toBe(10);
      const underlay = await page.locator('.m-screen-viewport').boundingBox();
      const editor = page.getByRole('dialog', { name: 'Native tabs form' });
      const info = page.getByRole('dialog', { name: 'Read-only fixture' });
      await page.locator('.m-info-trigger').click();
      const readOnly = info.locator('[data-tabletop-sheet]');
      await readOnly.waitFor();
      const readBox = (await readOnly.boundingBox())!;
      expect(readBox.y).toBeGreaterThanOrEqual(lowerEdge + 12);
      expect(readBox.y + readBox.height).toBeCloseTo(height, 0);
      await info.locator('.m-sheet-close').click();
      await info.waitFor({ state: 'detached' });
      await open.click();
      const form = editor.locator('[data-tabletop-sheet-editing]');
      await form.waitFor();
      const initialBox = (await form.boundingBox())!;
      expect(initialBox.x).toBe(30);
      expect(initialBox.width).toBe(720);
      if (android) expect(initialBox.y).toBeGreaterThanOrEqual(12);
      else expect(initialBox.y).toBe(12);
      expect(initialBox.y + initialBox.height).toBeCloseTo(topEdge, 0);
      expect(await editor.locator('.m-form-body').evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
      expect(await editor.locator('.m-form-foot button').last().isVisible()).toBe(true);
      const field = editor.getByRole('textbox', { name: 'Native tabs text' });
      await field.fill('Draft survives');
      if (!android) {
        await report(340);
        await expect.poll(async () => {
          const box = await form.boundingBox();
          return box !== null ? Math.round(box.y + box.height) : null;
        }).toBe(340);
        expect(await field.inputValue()).toBe('Draft survives');
        await report(height);
        await expect.poll(async () => {
          const box = await form.boundingBox();
          return box !== null ? Math.round(box.y + box.height) : null;
        }).toBe(topEdge);
      }
      await editor.getByRole('combobox', { name: 'Stacked chooser' }).click();
      const picker = page.locator('.m-select-panel[data-tabletop-sheet]');
      await picker.waitFor();
      const pickerBox = (await picker.boundingBox())!;
      expect(pickerBox.y).toBeGreaterThanOrEqual(lowerEdge + 12);
      expect(pickerBox.width).toBe(640);
      expect(pickerBox.y + pickerBox.height).toBeCloseTo(height, 0);
      expect(await picker.evaluate(el => {
        const panel = el.getBoundingClientRect();
        const scrim = getComputedStyle(el.parentElement!, '::before');
        return { coversFullViewport: parseFloat(scrim.height) === innerHeight,
          bodyOutsideHinge: panel.top >= 422, bodyScrolls: el.scrollHeight > el.clientHeight };
      })).toEqual({ coversFullViewport: true, bodyOutsideHinge: true, bodyScrolls: true });
      await picker.locator('.m-select-x').click();
      await picker.waitFor({ state: 'detached' });
      expect(await field.inputValue()).toBe('Draft survives');
      await editor.locator('.m-sheet-close').click();
      const confirm = page.getByRole('dialog', { name: 'Discard draft?' });
      const confirmation = confirm.locator('[data-tabletop-sheet]');
      await confirmation.waitFor();
      const confirmationBox = (await confirmation.boundingBox())!;
      expect(confirmationBox.y).toBeGreaterThanOrEqual(lowerEdge + 12);
      expect(confirmationBox.y + confirmationBox.height).toBeCloseTo(height, 0);
      if (!android) {
        const footer = confirmation.locator('.m-form-foot button').last();
        const bottomGap = () => footer.evaluate(el =>
          el.closest('.m-form-panel')!.getBoundingClientRect().bottom - el.getBoundingClientRect().bottom);
        const fullBottomGap = await bottomGap();
        expect(fullBottomGap).toBeGreaterThanOrEqual(iosBottomInset);
        // A modeled keyboard can leave the lower pane visible but already hide the system gesture strip.
        const keyboardBottom = 620;
        await report(keyboardBottom);
        await expect.poll(async () => {
          const box = await confirmation.boundingBox();
          return box !== null ? Math.round(box.y + box.height) : null;
        }).toBe(keyboardBottom);
        expect(await bottomGap()).toBeCloseTo(fullBottomGap - iosBottomInset, 0);
        await report(height);
        await expect.poll(bottomGap).toBeCloseTo(fullBottomGap, 0);
      }
      await confirm.getByRole('button', { name: 'Discard', exact: true }).click();
      await editor.waitFor({ state: 'detached' });
      expect(await scroller.evaluate(el => el.scrollTop)).toBe(offset);
      expect(await page.locator('.m-screen-viewport').boundingBox()).toEqual(underlay);
    } finally { await page.close(); }
  }, 15_000);
  it.each([
    { width: 390, height: 760, split: false, gap: 96 },
    { width: 390, height: 580, split: true, gap: 81.2 },
    { width: 280, height: 300, split: true, gap: 12 },
  ])('rounds the tall portrait form without changing width or bottom ($width×$height, split: $split)', async ({ width, height, split, gap }) => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout&tabletop-sheet-test');
      const open = page.getByRole('button', { name: 'Open tab-blocking form' });
      await open.waitFor();
      if (split) await page.evaluate(({ width, height }) => {
        window.__polarisAndroidViewport = { sequence: 1, value: {
          width, height, portraitBottomSide: 'right', verticalBarSide: 'unspecified', multiWindow: true, reservedRegions: [],
        } };
        (window as any).__installPaneLayout();
      }, { width, height });
      await open.click();
      const dialog = page.getByRole('dialog', { name: 'Native tabs form' });
      const panel = dialog.locator('.m-form-panel[data-portrait-form-sheet]');
      await panel.waitFor();
      const geometry = () => panel.evaluate(el => {
        const bounds = el.getBoundingClientRect(), css = getComputedStyle(el);
        const scrim = el.parentElement!.querySelector('.m-form-scrim')!;
        const mask = getComputedStyle(scrim, '::before');
        return { x: bounds.x, width: bounds.width, top: bounds.top, bottom: bounds.bottom, radius: css.borderTopLeftRadius,
          rightRadius: css.borderTopRightRadius, bottomRadius: css.borderBottomLeftRadius, maskHeight: parseFloat(mask.height),
          effect: Number.parseFloat(css.getPropertyValue('--m-sheet-portrait-headroom')) };
      });
      const measured = await geometry();
      expect(measured.effect).toBeCloseTo(gap, 1);
      expect(measured.top).toBeCloseTo(gap, 0);
      expect(measured.x).toBe(0);
      expect(measured.width).toBe(width);
      expect(measured.bottom).toBe(height);
      expect(measured.radius).toBe('14px');
      expect(measured.rightRadius).toBe(measured.radius);
      expect(measured.bottomRadius).toBe('0px');
      expect(measured.maskHeight).toBe(height);
      expect(await panel.evaluate(el => {
        const body = el.querySelector('.m-form-body')!;
        body.insertAdjacentHTML('beforeend', '<div class="m-form-group">One</div><div class="m-form-group">Two</div>');
        return [getComputedStyle(body.lastElementChild!).borderTopWidth,
          getComputedStyle(el.querySelector('.m-form-head')!).borderBottomWidth,
          getComputedStyle(el.querySelector('.m-form-foot')!).borderTopWidth];
      })).toEqual(['0px', '1px', '1px']);
      if (!split) {
        const field = dialog.getByRole('textbox', { name: 'Native tabs text' });
        await field.fill('Draft survives');
        await page.evaluate(() => {
          const root = document.documentElement;
          Object.defineProperty(window.visualViewport!, 'height', { configurable: true, value: 330 });
          root.style.setProperty('--m-vv-height', '330px');
          root.style.setProperty('--m-vv-occluded-bottom', '430px');
          window.visualViewport!.dispatchEvent(new Event('resize'));
        });
        await expect.poll(async () => (await geometry()).effect).toBe(12);
        expect((await geometry()).top).toBe(12);
        expect((await geometry()).bottom).toBe(330);
        expect(await dialog.locator('.m-form-foot .primary').isVisible()).toBe(true);
        expect(await field.inputValue()).toBe('Draft survives');
      }
    } finally { await page.close(); }
  }, 15_000);
  it.each([[667, 390, false, 0], [844, 390, false, 0], [620, 360, true, 0], [620, 360, true, 12]] as const)(
    'reveals the Android editor itself on IME resize at %i×%i, split %s, inset %i', async (width, height, split, inset) => {
      const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
      page.setDefaultTimeout(5000);
      try {
        await page.goto(origin + '/__sheet-focus?native-tabs&android-theme&pane-layout&ime-reveal-test&tabletop-sheet-test');
        const open = page.getByRole('button', { name: 'Open tab-blocking form' });
        await open.waitFor();
        await page.evaluate(({ width, height, split, inset }) => {
          window.__polarisAndroidViewport = { sequence: 1, value: {
            width, height, top: inset, bottom: inset, left: inset, right: inset,
            portraitBottomSide: 'right', verticalBarSide: 'unspecified', multiWindow: split, reservedRegions: [],
          } };
          (window as any).__installPaneLayout();
          (window as any).__installVisibleViewport();
        }, { width, height, split, inset });
        await page.locator('html[data-mobile-navigation-rail]').waitFor({ state: 'attached' });
        const pageScroll = page.locator('.m-scroll');
        const scrollTop = await pageScroll.evaluate(el => (el.scrollTop = 10, el.scrollTop));
        await page.locator('.m-info-trigger').click();
        const details = page.getByRole('dialog', { name: 'Read-only fixture' });
        expect(await details.locator('[data-landscape-form-sheet]').count()).toBe(0);
        await details.locator('.m-sheet-close').click();
        await open.click();
        const dialog = page.getByRole('dialog', { name: 'Native tabs form' });
        const input = dialog.getByRole('textbox', { name: 'Native tabs text' });
        const panel = dialog.locator('.m-form-panel');
        await panel.locator('.m-form-body').waitFor();
        await input.fill('Retained draft');
        const rest = (await panel.boundingBox())!;
        if (inset === 0) expect(rest.y).toBeCloseTo(12, 0);
        const edge = Math.round(height * .62);
        const keyboard = (open: boolean) => page.evaluate(({ open, edge }) => {
          const viewport = window.visualViewport!;
          if (open) Object.defineProperty(viewport, 'height', { configurable: true, value: edge });
          else Reflect.deleteProperty(viewport, 'height');
          viewport.dispatchEvent(new Event('resize'));
        }, { open, edge });
        const submit = dialog.getByRole('button', { name: 'Save', exact: true });
        const cancel = dialog.getByRole('button', { name: 'Cancel', exact: true });
        const geometry = () => panel.evaluate((el, { inset, height }) => {
          const viewport = window.visualViewport!, root = document.documentElement;
          const bounds = el.getBoundingClientRect();
          const safe = { left: Math.max(viewport.offsetLeft, inset), top: Math.max(viewport.offsetTop, inset),
            right: Math.min(viewport.offsetLeft + viewport.width, root.clientWidth - inset),
            bottom: Math.min(viewport.offsetTop + viewport.height, height - inset) };
          const within = (r: DOMRect) => r.x >= safe.left && r.right <= safe.right &&
            r.y >= safe.top && r.bottom <= safe.bottom;
          const body = el.querySelector('.m-form-body')!;
          const clip = body.getBoundingClientRect();
          const field = body.querySelector('input')!;
          const f = field.getBoundingClientRect();
          const buttons = Array.from(el.querySelectorAll('.m-form-foot > button'));
          const [first, second] = buttons.map(n => n.getBoundingClientRect());
          return {
            sheetSafe: within(bounds),
            fieldVisible: within(f) && f.top >= clip.top && f.bottom <= clip.bottom,
            ownsFocus: field === document.activeElement,
            editorScrolled: body.scrollTop > 0,
            footerSameRow: buttons.length === 2 && Math.abs(first.top - second.top) < 1,
            actionsHit: buttons.map((node, index) => {
              const r = [first, second][index];
              return within(r) && r.width >= 44 && r.height >= 44 &&
                node.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
            }),
          };
        }, { inset, height });
        const expectEditingAboveKeyboard = async () => {
          // Split may keep its landscape cap under IME. Observe visible geometry and actual
          // input and footer reachability rather than the private cap's data attribute.
          await expect.poll(geometry).toEqual({ sheetSafe: true, fieldVisible: true, ownsFocus: true,
            editorScrolled: true, footerSameRow: true, actionsHit: [true, true] });
          expect(await input.inputValue()).toBe('Retained draft');
          expect(await pageScroll.evaluate(el => el.scrollTop)).toBe(scrollTop);
        };
        await keyboard(true);
        await expectEditingAboveKeyboard();
        await keyboard(false);
        await expect.poll(() => panel.boundingBox()).toEqual(rest);
        expect(await input.inputValue()).toBe('Retained draft');
        expect(await pageScroll.evaluate(el => el.scrollTop)).toBe(scrollTop);

        await input.focus();
        await keyboard(true);
        await expectEditingAboveKeyboard();
        await submit.click();
        const saveCount = () => page.evaluate(() => (window as any).__nativeTabs.imeSaveCount);
        expect(await saveCount()).toBe(1);
        await cancel.click();
        const discard = page.getByRole('dialog', { name: 'Discard draft?' });
        await discard.getByRole('button', { name: 'Cancel', exact: true }).click();
        await expect.poll(() => discard.isVisible()).toBe(false);
        expect(await input.inputValue()).toBe('Retained draft');
        expect(await saveCount()).toBe(1);
        expect(await pageScroll.evaluate(el => el.scrollTop)).toBe(scrollTop);
      } finally { await page.close(); }
    }, 15_000,
  );
  it('uses the landscape editor cap without moving the UIKit-guided outer pane edges', async () => {
    const width = 678, height = 466;
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, hasTouch: true });
    page.setDefaultTimeout(5000);
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&pane-layout');
      const open = page.getByRole('button', { name: 'Open tab-blocking form' });
      await open.waitFor();
      await page.evaluate(({ width, height }) => {
        document.documentElement.dataset.iosLayoutSource = 'uikit-viewport';
        (window as any).__nativeTabs.viewport(false, true, {
          width, height, top: 18, bottom: 12, verticalBarSide: 'left',
          keyboardVisibleBottom: height, verticalBarLayout: { frame: { x: 0, y: 0, width: 56, height } },
        });
        document.documentElement.dataset.iosVerticalBarSide = 'left';
        (window as any).__installPaneLayout();
      }, { width, height });
      await page.locator('html[data-ios-native-bar][data-mobile-navigation-rail="left"]').waitFor({ state: 'attached' });
      await open.click();
      const panel = page.getByRole('dialog', { name: 'Native tabs form' }).locator('.m-form-panel[data-landscape-form-sheet]');
      await panel.waitFor();
      await expect.poll(() => panel.boundingBox()).toEqual({ x: 64, y: 18, width: 606, height: 436 });
      expect(await panel.locator('.m-sheet-close').count()).toBe(1);
      const footer = (await panel.locator('.m-form-foot .primary').boundingBox())!;
      expect(footer.y + footer.height).toBeLessThanOrEqual(height - 12);
    } finally { await page.close(); }
  });
  it('keeps the dark canvas while a dropdown backdrop is in flight and the viewport rotates', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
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

  it('hands a sheet, its nested confirmation and its commands to the UIKit card on a foldable', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 860, height: 640 } });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&native-card&page-action&localized-back');
      await page.waitForFunction(() => Boolean((window as any).__nativeTabs));
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false, true, {
        width: 860, height: 640, keyboardVisibleBottom: 640, verticalBarSide: 'right',
      }));
      const card = (title: string) => page.waitForFunction(title => {
        const call = (window as any).__nativeTabs.calls.at(-1);
        return call?.card?.title === title && { ...call.card, visible: call.visible, backdrop: call.sheetBackdrop };
      }, title).then(handle => handle.jsonValue() as Promise<any>);
      const perform = (kind: string) => page.evaluate(kind => window.__polarisIosCard!.perform({ kind: kind as 'close' }), kind);
      const opacity = () => page.locator('.m-form-layer').first().evaluate(layer => getComputedStyle(layer).opacity);
      const form = await card('Native tabs form');
      expect(form).toMatchObject({ visible: true, close: { label: 'Close native tabs form' }, cancel: { label: 'Cancel' }, submit: { label: 'Save', disabled: false } });
      expect(form.backdrop).toBeUndefined();
      // The page stays as it was until UIKit holds its picture.
      expect(await opacity()).toBe('0');
      expect(await page.locator('.m-form-scrim').first().evaluate(scrim => getComputedStyle(scrim, '::before').display)).toBe('none');
      // The first native layout supplies a bottom inset. UIKit already adds it to the detent.
      await page.evaluate(() => window.__polarisIosCard!.layout({ width: 500, height: 400, bottom: 34 }));
      expect(await opacity()).toBe('1');
      const panel = page.locator('.m-form-panel').first();
      expect(await panel.boundingBox()).toMatchObject({ x: 0, y: 0, width: 500 });
      expect(await panel.evaluate(p => getComputedStyle(p).paddingBottom)).toBe('34px');
      expect((await card('Native tabs form')).height).toBe(form.height);
      expect(await page.getByRole('button', { name: 'Save', exact: true }).count()).toBe(0);
      await page.getByRole('textbox', { name: 'Native tabs text' }).fill('draft');

      // After a fold or a turn the page shows itself in the new posture, native buttons
      // included, while UIKit takes its picture. The sheet comes back as it was.
      const placement = (value?: string) => page.waitForFunction(value => {
        const action = (window as any).__nativeTabs.calls.at(-1).pageAction;
        return action?.items[0].kind === 'back' && action.placement === value;
      }, value);
      await page.evaluate(() => (window as any).__nativeTabs.go('settings', 'general'));
      await placement();
      await page.evaluate(async () => {
        (window as any).__nativeTabs.viewport(false, true, {
          width: 669, height: 869, keyboardVisibleBottom: 869, windowAspectRatio: .7,
        });
        await window.__polarisIosCard!.settle();
      });
      expect(await opacity()).toBe('0');
      await placement('bottom-companion');
      await page.evaluate(() => window.__polarisIosCard!.layout({ width: 500, height: 400, bottom: 0 }));
      expect(await opacity()).toBe('1');
      expect(await page.getByRole('textbox', { name: 'Native tabs text' }).inputValue()).toBe('draft');

      await perform('cancel');
      expect(await card('Discard draft?')).toMatchObject({ submit: { label: 'Discard' }, height: form.height });
      await perform('cancel');
      await card('Native tabs form');
      expect(await page.getByRole('textbox', { name: 'Native tabs text' }).inputValue()).toBe('draft');

      await perform('close');
      await card('Discard draft?');
      await perform('submit');
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1).card);
      // The removed sheet stays painted, and only painted, until UIKit has let go of the web view.
      expect(await page.locator('.m-form-panel').first().isVisible()).toBe(true);
      expect(await page.getByRole('dialog').count()).toBe(0);
      await page.evaluate(() => window.__polarisIosCard!.settle());
      expect(await page.locator('.m-form-panel').count()).toBe(0);
      expect(await page.locator('html').getAttribute('data-ios-card')).toBeNull();

      // UIKit opens the card on the half that was pressed. Its own buttons know where they are.
      const opener = page.getByRole('button', { name: 'Open tab-blocking form' });
      const { x, width } = (await opener.boundingBox())!;
      await opener.click();
      expect((await card('Native tabs form')).x).toBeCloseTo(x + width / 2, 0);
      await page.evaluate(() => window.__polarisIosCard!.layout({ width: 500, height: 400, bottom: 0 }));
      await perform('cancel');
      await card('Discard draft?');
      await perform('submit');
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1).card);
      await page.evaluate(() => window.__polarisIosCard!.settle());
      await opener.evaluate((button: HTMLButtonElement) => button.click());
      expect((await card('Native tabs form')).x).toBeUndefined();

      // A card still on its way in misses a sheet that closes and the one opened after it.
      // Its buttons reach the sheet that is there now.
      await page.evaluate(() => window.__polarisIosCard!.layout({ width: 500, height: 400, bottom: 0 }));
      await perform('cancel');
      await card('Discard draft?');
      await perform('submit');
      await page.waitForFunction(() => !(window as any).__nativeTabs.calls.at(-1).card);
      await opener.evaluate((button: HTMLButtonElement) => button.click());
      await card('Native tabs form');
      expect(await page.locator('.m-form-panel').count()).toBe(1);
      expect(await opacity()).toBe('1');
      await perform('cancel');
      await card('Discard draft?');
    } finally { await page.close(); }
  });
  it('extends a landscape sheet only across its own width, above a separate full-window dimmed canvas', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 844, height: 390 } });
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
        const scrim = document.querySelector('.m-form-scrim[data-full-window-scrim]')!;
        const swatch = document.createElement('canvas').getContext('2d')!;
        for (const color of [getComputedStyle(document.body).backgroundColor,
          getComputedStyle(scrim, '::before').backgroundColor]) {
          swatch.fillStyle = color;
          swatch.fillRect(0, 0, 1, 1);
        }
        const [r, g, b] = swatch.getImageData(0, 0, 1, 1).data;
        const expectedDimmed = (r << 16) | (g << 8) | b;
        const canvas = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]')?.content;
        return { visible, sheetBackdrop, left: left / innerWidth, right: right / innerWidth,
          canvas, expectedDimmed, page: getComputedStyle(document.body).backgroundColor };
      });
      let actual = await metrics();
      expect(actual.visible).toBe(false);
      expect(actual.canvas).toBe(actual.page);
      expect(actual.sheetBackdrop.dimmed).toBe(actual.expectedDimmed);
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
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__sheet-focus?native-tabs&unsupported');
      const web = page.locator('.m-nav');
      await web.waitFor();
      await page.evaluate(() => (window as any).__nativeTabs.viewport(false));
      await page.waitForFunction(() => (window as any).__nativeTabs.calls.length === 1);
      const previousDocumentId = await page.evaluate(() => (window as any).__nativeTabs.calls[0].documentId);
      expect(await web.locator('button').count()).toBe(5);
      await page.evaluate(() => (window as any).__nativeTabs.intent('nodes'));
      expect(await page.locator('[data-active]').textContent()).toBe('home');
      await web.locator('button').nth(1).click();
      await expect.poll(() => page.locator('[data-active]').textContent()).toBe('nodes');
      expect(await page.evaluate(() => (window as any).__nativeTabs.calls.length)).toBe(1);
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
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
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
      expect(await page.locator('.m-nav').getByRole('button', { name: 'Routing', exact: true }).getAttribute('aria-current')).toBe('page');
    } finally { await page.close(); }
  });
  it('simple selector reveals current row, traps Tab, and close paths restore its trigger', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } }); await page.goto(origin + '/__sheet-focus');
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
  it('keeps a pinned first choice visible without covering the next keyboard target', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 480 } });
    try {
      await page.goto(origin + '/__sheet-focus?pinned-choice');
      const trigger = page.getByRole('combobox', { name: 'Simple choice' });
      await trigger.press('Enter');
      const list = page.getByRole('listbox', { name: 'Simple choice' });
      await list.getByRole('option', { name: 'Option 32', exact: true }).and(page.locator(':focus')).waitFor();
      expect(await list.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
      const reset = list.getByRole('option', { name: 'Option 0', exact: true });
      expect(await reset.evaluate(el => getComputedStyle(el.parentElement!).position)).toBe('sticky');
      await reset.scrollIntoViewIfNeeded();
      expect(await reset.evaluate(el => {
        const r = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      })).toBe(true);
      await page.keyboard.press('Home');
      await page.keyboard.press('ArrowDown');
      const next = list.getByRole('option', { name: 'Option 1', exact: true });
      await expect.poll(() => next.evaluate(el => {
        const r = el.getBoundingClientRect();
        return document.activeElement === el &&
          el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      })).toBe(true);
      await page.keyboard.press('Escape');
      await trigger.and(page.locator(':focus')).waitFor();
    } finally { await page.close(); }
  });
  it('selected grouped row gets focus after reset, and nested info Escape only closes the top layer', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } }); await page.goto(origin + '/__sheet-focus');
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
      const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width, height }, deviceScaleFactor: 2 });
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
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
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
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 390, height: 844 } });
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
