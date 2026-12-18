import path from 'node:path';
import { tmpdir } from 'node:os';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { HomeNodePickerList } from '/src/mobile/home/HomeNodePickerList';
import { NodeMenu } from '/src/components/screens/home/NodeMenu';
import { MobileSpeedTestProgress } from '/src/mobile/MobileSpeedTestProgress';
import { SheetHeading } from '/src/mobile/SheetHeading';
import { useMobileSpeedTestStore as store } from '/src/mobile/use-mobile-speed-test';
import { useNodeSortStore as sortStore } from '/src/store/use-node-sort-store';
import zhCN from '/src/i18n/locales/zh-CN.json';
import i18n, { i18nReady } from '/src/i18n';
import '/src/styles/index.css';
import '/src/mobile/mobile.css';
import '/src/mobile/home/home.css';
import '/src/mobile/redesign.css';
await i18nReady; i18n.addResourceBundle('zh-CN','translation',zhCN,true,true); await i18n.changeLanguage('zh-CN');
const t=(key,opts)=>i18n.t(key,opts);
const servers=[
 {id:'manual',name:'Manual fixture',protocol:'socks',address:'manual.invalid',port:1},
 {id:'orphan',name:'Orphan fixture',protocol:'http',address:'orphan.invalid',port:2,subscriptionId:'gone'},
 {id:'mesh',name:'Mesh fixture',protocol:'tailscale',address:'',port:0},
 {id:'sub-a',name:'Selected fixture',protocol:'vmess',address:'selected.invalid',port:3,subscriptionId:'first'},
 {id:'sub-b',name:'Other fixture',protocol:'trojan',address:'other.invalid',port:4,subscriptionId:'second'},
];
const subscriptions=[{id:'first',name:'First subscription'},{id:'second',name:'Second subscription'},{id:'empty',name:'Empty subscription'}];
const extra=[
 {id:'slow',name:'Slow fixture',protocol:'socks',address:'slow.invalid',port:5},
 {id:'fast',name:'Fast fixture',protocol:'socks',address:'fast.invalid',port:6},
 {id:'zero',name:'Zero fixture',protocol:'socks',address:'zero.invalid',port:7},
 {id:'stale',name:'Stale fixture',protocol:'socks',address:'stale.invalid',port:8},
 {id:'fail',name:'Failed fixture',protocol:'socks',address:'fail.invalid',port:9},
 {id:'unknown',name:'Unknown fixture',protocol:'socks',address:'unknown.invalid',port:10},
 ...Array.from({length:14},(_,i)=>({id:'filler-'+i,name:'Filler '+i,protocol:'socks',address:'filler.invalid',port:20+i})),
];
const many=Array.from({length:Number(new URLSearchParams(location.search).get('nodes')??0)},(_,i)=>({id:'many-'+i,name:'Many '+i,protocol:'socks',address:'many.invalid',port:1000+i,subscriptionId:'first'}));
servers.push(...many);
const latencies={manual:80,orphan:20,slow:400,fast:3,zero:0,stale:1,fail:-1};
const test=window.__pickerTest={picked:null,store,sortStore,showExtra:()=>{}};
function App(){
 const [query,setQuery]=useState('');const [selected,setSelected]=useState(many.at(-100)?.id??'sub-a');const [open,setOpen]=useState(true);const [screen,setScreen]=useState('home');const [rich,setRich]=useState(false);
 const sortByLatency=sortStore(state=>state.sortByLatency);test.showExtra=()=>setRich(true);
 const rows=[...servers,...(rich?extra:[])].map(server=>({server,isCurrent:server.id===selected,protocolLabel:server.protocol,stagedOnly:false,latencyMs:latencies[server.id],latencyStale:server.id==='stale'}));
 if(location.search.includes('desktop'))return <div style={{position:'relative',width:450}}><NodeMenu open servers={servers} subscriptions={subscriptions} selectedServerId={selected} latencies={{}} blockDisabledReason={null} onPick={id=>test.picked=id} onPickDirect={()=>{}} onPickBlock={()=>{}} onTestAll={ids=>test.tested=ids.length} onManage={()=>{}}/></div>;
 return <main className="mobile-root m-shell">
  <button onClick={()=>setOpen(value=>!value)}>开关列表</button>
  <button onClick={()=>setSelected(null)}>无当前节点</button>
  <button onClick={()=>setScreen(value=>value==='home'?'nodes':'home')}>切换页面</button>
  {open&&<div className="h-sheet h-picker-sheet" role="dialog" aria-label="选择节点">
   <SheetHeading title="选择节点" closeLabel="关闭" onClose={()=>setOpen(false)} className="h-sheethead" titleClassName="h-sheettitle"/>
   <div className="h-picker-search">
    <input className="h-search" aria-label="搜索节点" value={query} onChange={e=>setQuery(e.target.value)}/>
    <button type="button" className="h-picker-sort" role="switch" aria-checked={sortByLatency} aria-label={t('home.sortByLatency')} onClick={()=>sortStore.getState().toggleSortByLatency()}>
     <svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true"><path d="M3 5h14M3 10h10M3 15h6"/></svg><span>{t('home.latencyShort')}</span>
    </button>
   </div>
   <div className="h-picker-scroll">
    <ul className="h-picklist"><li><button className="h-pickrow">直连</button></li><li><button className="h-pickrow">阻断</button></li></ul>
    <HomeNodePickerList rows={rows} subscriptions={subscriptions} query={query} sortByLatency={sortByLatency} t={t} onUseAsExit={server=>test.picked=server.id}/>
   </div>
  </div>}
  <div data-speed-screen={screen} key={screen}><MobileSpeedTestProgress/></div>
 </main>;
}
createRoot(document.getElementById('root')).render(<App/>);
`;
const fullHomeEntry = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { MobileShell } from '/src/mobile/MobileShell';
import { HomeScreenView } from '/src/mobile/home/HomeScreenView';
import zhCN from '/src/i18n/locales/zh-CN.json';
import i18n, { i18nReady } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/home/home.css';
import '/src/mobile/redesign.css';
await i18nReady; i18n.addResourceBundle('zh-CN','translation',zhCN,true,true); await i18n.changeLanguage('zh-CN');
const t=(key,opts)=>i18n.t(key,opts);
const noop=()=>{};
const servers=[
 ...Array.from({length:22},(_,i)=>({id:'manual-'+i,name:'Manual node '+i,protocol:'socks',address:'manual.invalid',port:100+i})),
 {id:'sub-a',name:'Selected fixture',protocol:'vmess',address:'selected.invalid',port:443,subscriptionId:'first'},
];
function App(){
 const [query,setQuery]=useState('');const [open,setOpen]=useState(true);
 const props={t,writeErrors:{},core:'running',connState:'connected',
  node:{kind:'node',name:'Selected fixture',protocolLabel:'VMess',flagSrc:null,latencyMs:24,latencyStale:false},
  onToggleConnect:noop,onNetworkCheck:noop,networkCheckBusy:false,networkCheckTip:'网络检测',
  latencyCheck:{busyKind:null,error:null,feedback:null,blocked:null,blockedStatus:'mobileHome.notApplicable',allUnavailable:null,onRunCurrent:noop,onRunAll:noop,stop:null},
  tsExitWarning:'none',onTsExitAction:noop,pickerOpen:open,onOpenPicker:()=>setOpen(true),onClosePicker:()=>setOpen(false),
  pickerQuery:query,onPickerQuery:setQuery,
  pickRows:servers.map(server=>({server,isCurrent:server.id==='sub-a',stagedOnly:false,latencyMs:server.id==='sub-a'?24:undefined,latencyStale:false,protocolLabel:server.protocol})),
  pickerSubscriptions:[{id:'first',name:'First subscription'}],onUseAsExit:noop,onPickSentinel:noop,blockDisabledReason:null,
  routing:'smart',reverseRouting:false,
  exitRegion:{kind:'flag',code:'hk'},exitFlagSrc:null,exitIsDirect:false,exitProbing:false,onSetRouting:noop,exitIp:null,
  unlock:[],unlockCheckedLabel:'common.relJustNow',unlockRunning:false,unlockDetailId:null,onOpenUnlockDetail:noop,onCloseUnlockDetail:noop,
  samples:[],composition:[],ruleHits:[],hosts:[],hostsMasked:false,hostQuery:'',onHostQuery:noop,
  ruleSubject:null,ruleSubjectView:'menu',onOpenRuleSubject:noop,onCloseRuleSubject:noop,onRuleSubjectView:noop,onQuickRule:noop,
  onOpenNewRule:noop,
  appendQuery:'',onAppendQuery:noop,appendTargets:[],onAppendToRule:noop,
  windowBytes:0,windowConnections:0,kernelConnections:0};
 return <MobileShell active="home" onSelect={noop}><HomeScreenView {...props}/></MobileShell>;
}
createRoot(document.getElementById('root')).render(<App/>);
`;
const speedFeedbackEntry = `
import { useHomeSpeedTest } from '/src/mobile/home/use-home-speed-test';
import { receiveSpeedTestRun } from '/src/store/use-speed-test-run';
import { api } from '/src/ipc';
${fullHomeEntry.replace(
  "const [query,setQuery]=useState('');const [open,setOpen]=useState(true);",
  "const [query,setQuery]=useState('');const [open,setOpen]=useState(false);const speed=useHomeSpeedTest({servers,diskServers:servers,selectedId:'sub-a',running:true,routing:'smart'});window.__speedFeedback.view=()=>speed;",
).replace(
  "latencyCheck:{busyKind:null,error:null,feedback:null,blocked:null,blockedStatus:'mobileHome.notApplicable',allUnavailable:null,onRunCurrent:noop,onRunAll:noop,stop:null}",
  'latencyCheck:speed',
).replace(
  'function App(){',
  "const pending=[];const control=window.__speedFeedback={calls:0,stopped:[],run:receiveSpeedTestRun,resolve:receipt=>pending.shift()?.resolve(receipt),view:()=>null};api.server.speedTest=(ids)=>new Promise(resolve=>{control.calls++;pending.push({ids,resolve});});api.server.stopSpeedTest=async runId=>{control.stopped.push(runId);return true;};function App(){",
)}
`;
const sentinelEntry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { MobileHomeScreen } from '/src/mobile/home/MobileHomeScreen';
import { useAppStore } from '/src/store/app-store';
import { withConfigWriteLock } from '/src/lib/config-write-lock';
import { api } from '/src/ipc';
import { configApi } from '/src/ipc/api/config';
import { windowApi } from '/src/ipc/api/system';
import { setToastImpl } from '/src/lib/error-handler';
import i18n, { i18nReady } from '/src/i18n';
import zhCN from '/src/i18n/locales/zh-CN.json';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/home/home.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
await i18nReady;
i18n.addResourceBundle('zh-CN','translation',zhCN,true,true); await i18n.changeLanguage('zh-CN');
const config={selectedServerId:'node-a',proxyMode:'smart',servers:[{id:'node-a',name:'Fixture node',protocol:'socks',address:'fixture.invalid',port:1}],subscriptions:[]};
const fixture=window.__sentinelTest={calls:[],messages:[],selected:()=>useAppStore.getState().selectedServerId,setRouting(mode){useAppStore.setState(s=>({config:{...s.config,proxyMode:mode}}));}};
fixture.clearServers=()=>useAppStore.setState(s=>({servers:[],config:{...s.config,servers:[]}}));
fixture.setStore=patch=>useAppStore.setState(patch);
api.stats.onStatsUpdated=()=>()=>{};
api.stats.onConnectionsDetail=()=>()=>{};
api.stats.subscribe=async()=>{};
api.stats.unsubscribe=async()=>{};
configApi.get=async()=>useAppStore.getState().config;
configApi.onChanged=()=>()=>{};
windowApi.startupConfigFlags=async()=>({});
setToastImpl({success:text=>fixture.messages.push(['success',text]),info:text=>fixture.messages.push(['info',text]),warning:text=>fixture.messages.push(['warning',text])});
useAppStore.setState({config,servers:config.servers,selectedServerId:'node-a',switchServer:id=>withConfigWriteLock(async()=>{
 fixture.calls.push(id);useAppStore.setState(s=>({selectedServerId:id,config:{...s.config,selectedServerId:id}}));
 if(fixture.hold){fixture.hold=false;await new Promise(resolve=>{fixture.release=resolve;});}
 return {status:'pending'};
})});
createRoot(document.getElementById('root')).render(<MobileHomeScreen/>);
`;
const networkEntry = sentinelEntry.replace("import { api } from '/src/ipc';", "import { api, unlockApi } from '/src/ipc';\nimport { HomeScreen } from '/src/components/screens/home/HomeScreen';\nimport { MobileConnectionsScreen } from '/src/mobile/connections/MobileConnectionsScreen';\nimport { MobileToaster } from '/src/mobile/MobileToaster';\nimport { MobileNodesScreen } from '/src/mobile/nodes/MobileNodesScreen';\nimport { MeasurementStartNotice } from '/src/mobile/MeasurementStartNotice';\nimport { EMPTY_TRAFFIC_BUFFER } from '/src/mobile/home/traffic-buffer';").replace(
  "createRoot(document.getElementById('root')).render(<MobileHomeScreen/>);",
  `
const params=new URLSearchParams(location.search);
if(params.get('surface')!=='desktop')document.documentElement.dataset.mobileOs = params.get('os') || 'ios';
const net=window.__networkTest={manual:[],raw:[],speeds:[],cancels:[],mainStarts:0,mainStops:0,
 status:{running:false,mainGeneration:6},requestId:null,finish:null,
 state:()=>useAppStore.getState(),setSelection(id){useAppStore.setState({selectedServerId:id});},cancelReject:null,leave:null,
 hold:false,pending:{},release(kind){net.pending[kind]?.();delete net.pending[kind];},
 setUnlock(patch){useAppStore.getState().setUnlock(patch);},
 setStatus(status){net.status={actualServerId:status.running?'node-a':null,...status};useAppStore.getState().setProxyStatus(net.status);},
 setIpInfo(snapshot){useAppStore.getState().setIpInfo(snapshot);},
 topics:{},subscribes:{},closes:[],
 listen(topic,cb){net.topics[topic]=cb;return()=>{if(net.topics[topic]===cb)delete net.topics[topic];};}};
api.stats.onStatsUpdated=cb=>net.listen('stats',cb);
api.stats.onConnectionsDetail=cb=>net.listen('detail',cb);
api.stats.onConnectionsAggregate=cb=>net.listen('aggregate',cb);
api.stats.subscribe=async topic=>{
 net.subscribes[topic]=(net.subscribes[topic]??0)+1;
 if(topic==='detail'&&net.detailBaseline) net.topics.detail(net.detailBaseline);
 if(topic==='stats'&&net.statsBaseline){
  net.topics.stats(net.statsBaseline);
  net.statsBaseline=null;
 }
};
api.connections.close=async id=>{net.closes.push(id);return {ok:true};};
const ip={revision:5,direct:null,proxy:null,updatedAt:123};
const unlock={results:{},checkedAt:123,egress:null};
useAppStore.setState({privacyMode:false,proxyStatus:params.has('cold')?null:net.status,ipInfo:{revision:0,direct:null,proxy:null,updatedAt:0}});
api.proxy.getStatus=async()=>net.status;api.config.meshRouteReport=async()=>null;
api.proxy.start=async()=>{net.mainStarts++;};api.proxy.stop=async()=>{net.mainStops++;};
api.ipInfo.get=async()=>{net.raw.push('ip');if(net.hold)await new Promise(resolve=>{net.pending.ip=resolve;});return ip;};
unlockApi.run=async()=>{net.raw.push('unlock');if(net.hold)await new Promise(resolve=>{net.pending.unlock=resolve;});return {...unlock,checkedAt:Date.now()};};
unlockApi.cancelManualCheck=id=>{net.cancels.push(id);return new Promise((_resolve,reject)=>{net.cancelReject=reject;});};
function measurementContext(){return net.status.iosMeasurement
 ? {mainGeneration:7,iosMeasurementEpoch:net.status.iosMeasurement.epoch}
 : {mainGeneration:7,startTime:123};}
unlockApi.manualCheck=(requestId,force,allowStart)=>new Promise(resolve=>{
 net.manual.push({requestId,force,allowStart});net.requestId=requestId;
 const context=measurementContext();
 net.finish=(ipError,unlockError,settled=context)=>resolve({context:{requestId,...settled},
  ipInfo:ipError?{error:{code:ipError}}:{data:settled.iosMeasurementEpoch?{...ip,revision:net.manual.length+4,
   proxy:{ip:'198.51.100.5'},iosMeasurementEpoch:settled.iosMeasurementEpoch}:ip},
  unlock:unlockError?{error:{code:unlockError}}:{data:unlock}});
});
api.server.speedTest=async ids=>{net.speeds.push(ids);const runId=String(net.speeds.length);if(net.hold)await new Promise(resolve=>{net.pending.speed=resolve;});return {runId,results:{'node-a':24},outcome:'completed',notInPool:[],tsNotReady:[],
 measurementContext:{runId,requestId:'speed-'+runId,...measurementContext()}};};
function Host(){
 const [home,setHome]=React.useState(true);
 const trafficHistory=React.useRef(EMPTY_TRAFFIC_BUFFER);
 net.leave=()=>setHome(false);
 net.reopen=()=>setHome(true);
 const surface=params.get('surface');
 return <>{home?(surface==='desktop'?<HomeScreen/>:surface==='connections'?<MobileConnectionsScreen/>:surface==='nodes'?<MobileNodesScreen/>:<MobileHomeScreen trafficHistory={trafficHistory}/>)
  :<p>Other screen</p>}<MobileToaster/><MeasurementStartNotice/></>;
}
createRoot(document.getElementById('root')).render(<Host/>);
`,
);
const authWarningEntry = sentinelEntry.replace("import { api } from '/src/ipc';", `
import { api } from '/src/ipc';
import { MobileNodesScreen } from '/src/mobile/nodes/MobileNodesScreen';
import { useMobileFormStore } from '/src/mobile/forms/form-store';
import { useTailscaleLoginProgressStore } from '/src/store/use-tailscale-login-progress-store';
`).replace("createRoot(document.getElementById('root')).render(<MobileHomeScreen/>);", `
const params=new URLSearchParams(location.search);document.documentElement.dataset.mobileOs=params.get('os')||'ios';
const ts={...config.servers[0],protocol:'tailscale',tailscaleSettings:{exitNode:'fixture-exit'}};
const auth=window.__authWarning={opens:[],panels:()=>useMobileFormStore.getState().stack,
 reset(){auth.opens=[];useMobileFormStore.setState({stack:[]});},
 attempt(phase,url){useTailscaleLoginProgressStore.getState().begin('node-a','B');useTailscaleLoginProgressStore.getState().apply({serverId:'node-a',attemptId:'B',phase,url,mainGeneration:7,identityEpoch:'epoch-B'});}};
useAppStore.setState({config:{...config,servers:[ts]},servers:[ts],proxyStatus:{running:true,actualServerId:'node-a',mainGeneration:7,startTime:123},
 tailscaleStatuses:{'node-a':{serverId:'node-a',nodeName:'fixture',backendState:'NeedsLogin',loggedIn:false,expired:false,peers:[],tailscaleIPs:[],authURL:'https://login.example/status-A'}},
 tailscaleAuthUrls:{'node-a':'https://login.example/store-A'}});
api.config.meshRouteReport=async()=>null;api.system.openExternal=async url=>{auth.opens.push(url);};
createRoot(document.getElementById('root')).render(params.get('screen')==='nodes'?<MobileNodesScreen/>:<MobileHomeScreen/>);
`);
let browser: Browser; let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile picker and measured task consumers', () => {
  setupViteBrowser('polaris-picker-speed-vite-', root, {
    name:'picker-speed-fixture',resolveId(id){if(id==='/picker-speed-fixture.tsx'||id==='/full-home-fixture.tsx'||id==='/speed-feedback-fixture.tsx'||id==='/sentinel-fixture.tsx'||id==='/network-fixture.tsx'||id==='/auth-warning-fixture.tsx')return id;},load(id){if(id==='/picker-speed-fixture.tsx')return entry;if(id==='/full-home-fixture.tsx')return fullHomeEntry;if(id==='/speed-feedback-fixture.tsx')return speedFeedbackEntry;if(id==='/sentinel-fixture.tsx')return sentinelEntry;if(id==='/network-fixture.tsx')return networkEntry;if(id==='/auth-warning-fixture.tsx')return authWarningEntry;},
    configureServer(vite){vite.middlewares.use(async(req,res,next)=>{
      const route=req.url?.split('?')[0];
      if(route!=='/__picker-speed'&&route!=='/__full-home'&&route!=='/__speed-feedback'&&route!=='/__sentinel'&&route!=='/__network'&&route!=='/__auth-warning')return next();
      const full=req.url?.includes('full-home');
      const sentinel=req.url?.includes('sentinel');
      const speed=req.url?.includes('speed-feedback');
      const network=route==='/__network';
      const authWarning=route==='/__auth-warning';
      const html=await vite.transformIndexHtml(full?'/__full-home':sentinel?'/__sentinel':speed?'/__speed-feedback':network?'/__network':authWarning?'/__auth-warning':'/__picker-speed',
        '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/'+(full?'full-home-fixture':sentinel?'sentinel-fixture':speed?'speed-feedback-fixture':network?'network-fixture':authWarning?'auth-warning-fixture':'picker-speed-fixture')+'.tsx"></script></html>');
      res.setHeader('Content-Type','text/html');res.end(html);
    });},
  }, (readyBrowser, readyOrigin) => {
    browser = readyBrowser;
    origin = readyOrigin;
  });
  it('PC provenance/default folding, physical header clicks, search and reopen preserve their actual semantics',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});await page.goto(origin+'/__picker-speed');
    const groups=page.locator('.h-pick-group');await groups.first().waitFor();
    expect(await groups.evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-group-id')))).toEqual(['manual','mesh','first','second']);
    expect(await page.locator('[data-picker-node]').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-picker-node')))).toEqual(['sub-a']);
    expect(await groups.first().boundingBox()).toMatchObject({height:44});
    await groups.first().click();
    expect(await page.locator('[data-picker-node="orphan"]').count()).toBe(1);
    expect(await page.locator('[data-picker-node="manual"]').count()).toBe(1);
    await page.locator('[data-group-id="first"]').click();
    await page.getByRole('textbox',{name:'搜索节点'}).fill('other.invalid');
    expect(await page.locator('[data-picker-node]').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-picker-node')))).toEqual(['sub-b']);
    expect(await groups.first().isDisabled()).toBe(true);
    expect(await groups.first().evaluate(node=>getComputedStyle(node).opacity)).toBe('1');
    await page.getByRole('textbox',{name:'搜索节点'}).fill('tailscale');
    expect(await page.locator('[data-picker-node]').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-picker-node')))).toEqual(['mesh']);
    await page.getByRole('textbox',{name:'搜索节点'}).fill('');
    expect(await page.locator('[data-picker-node]').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-picker-node')))).toEqual(['manual','orphan']);
    await page.locator('[data-picker-node="orphan"] button').click();expect(await page.evaluate(()=>(window as any).__pickerTest.picked)).toBe('orphan');
    expect(await page.locator('ul.h-picklist ul, button button').count()).toBe(0);
    await page.getByRole('button',{name:'开关列表'}).click();await page.getByRole('button',{name:'开关列表'}).click();
    expect(await page.locator('[data-picker-node]').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-picker-node')))).toEqual(['sub-a']);
    await page.getByRole('button',{name:'无当前节点'}).click();
    await page.getByRole('button',{name:'开关列表'}).click();await page.getByRole('button',{name:'开关列表'}).click();
    await page.waitForFunction(()=>document.querySelectorAll('[data-picker-node]').length===0);
    await page.close();
  },30_000);
  it.each([
    ['desktop','.node-menu','.nm-item','#nm-search-inp'],
    ['mobile','.h-picker-scroll','[data-picker-node]','input[aria-label="搜索节点"]'],
  ])('%s opens a long list on the current node and draws only the rows near it',async(surface,scroller,row,search)=>{
    const page=await browser.newPage({viewport:{width:surface==='mobile'?390:1180,height:844}});await page.goto(origin+'/__picker-speed?nodes=1000&'+surface);
    const named=(index:number)=>page.locator(row).filter({hasText:new RegExp('Many '+index+'(?!\\d)')});
    await expect.poll(()=>named(900).isVisible()).toBe(true);
    expect(await named(900).evaluate((element,box)=>{const at=element.getBoundingClientRect(),view=element.closest(box)!.getBoundingClientRect();return at.top>=view.top&&at.bottom<=view.bottom;},scroller)).toBe(true);
    expect(await page.locator(row).count()).toBeLessThan(80);
    await page.locator(scroller).evaluate(element=>element.scrollTo({top:element.scrollHeight,behavior:'instant'}));
    await expect.poll(()=>page.locator(row).filter({hasText:'Other fixture'}).count()).toBe(0);
    await page.locator(search).fill('Many 7');
    await expect.poll(()=>named(7).count()).toBe(1);
    await named(7).locator(surface==='mobile'?'button':':scope').click();
    expect(await page.evaluate(()=>(window as unknown as {__pickerTest:{picked:string}}).__pickerTest.picked)).toBe('many-7');
    await page.close();
  });

  it('sorts only within each group, preserves folding, and restores natural name order when switched off',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:2400}});await page.goto(origin+'/__picker-speed');
    await page.locator('.h-pick-group').first().waitFor();
    await page.evaluate(()=>(window as any).__pickerTest.showExtra());
    await page.locator('[data-group-id="manual"]').click();
    const ids=()=>page.locator('[data-picker-node]').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-picker-node')));
    const groups=()=>page.locator('.h-pick-group').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('data-group-id')));
    const nameOrder=['fail','fast',...Array.from({length:14},(_,i)=>'filler-'+i),'manual','orphan','slow','stale','unknown','zero','sub-a'];
    expect(await ids()).toEqual(nameOrder);
    expect(await groups()).toEqual(['manual','mesh','first','second']);
    const sort=page.getByRole('switch',{name:'按延迟排序'});
    expect(await sort.getAttribute('aria-checked')).toBe('false');
    await sort.click();
    expect(await sort.getAttribute('aria-checked')).toBe('true');
    expect((await ids()).slice(0,6)).toEqual(['zero','fast','orphan','manual','slow','fail']);
    expect((await ids()).indexOf('stale')).toBeGreaterThan((await ids()).indexOf('fail'));
    expect((await ids()).indexOf('unknown')).toBeGreaterThan((await ids()).indexOf('stale'));
    expect(await groups()).toEqual(['manual','mesh','first','second']);
    expect(await page.locator('[data-group-id="manual"]').getAttribute('aria-expanded')).toBe('true');
    expect(await page.evaluate(()=>localStorage.getItem('polaris.nodeSortByLatency'))).toBe('true');
    await sort.click();
    expect(await ids()).toEqual(nameOrder);
    await page.close();
  },30_000);
  it('reuses the shared neutral paint for the latency control in both themes and keeps its state', async () => {
    const page = await browser.newPage({viewport:{width:390,height:844}});
    try {
      await page.goto(origin + '/__picker-speed');
      const sort = page.locator('.h-picker-sort');
      await sort.waitFor();
      await page.evaluate(() => {
        const ref = document.createElement('button');
        ref.className = 'm-settings-btn';
        ref.id = 'neutral-paint-reference';
        document.querySelector('.m-shell')!.append(ref);
      });
      const paint = (selector: string) => page.locator(selector).evaluate(el => {
        const p = getComputedStyle(el, '::before');
        return [p.backgroundColor, p.borderTopColor, p.boxShadow, getComputedStyle(el).color];
      });
      for (const theme of ['light','dark']) {
        await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
        const ref = await paint('#neutral-paint-reference');
        const before = await paint('.h-picker-sort');
        expect(before.slice(0,3)).toEqual(ref.slice(0,3));
        expect(before[0]).toBe(theme === 'light' ? 'rgb(255, 255, 255)' : 'rgb(25, 35, 46)');
        await sort.focus();
        await sort.press('Space');
        expect(await sort.getAttribute('aria-checked')).toBe('true');
        const selected = await paint('.h-picker-sort');
        expect(selected[0]).toBe(before[0]);
        expect(selected[2]).toBe(before[2]);
        expect(selected[3]).not.toBe(before[3]);
        await sort.press('Space');
        expect(await sort.getAttribute('aria-checked')).toBe('false');
      }
    } finally { await page.close(); }
  },30_000);
  it('keeps the heading and search reachable while a long picker list scrolls on all mobile widths and themes',async()=>{
    for (const width of [320,390,768]) for (const theme of ['light','dark']) {
      const page=await browser.newPage({viewport:{width,height:740}});await page.goto(origin+'/__picker-speed');
      await page.locator('.h-pick-group').first().waitFor();
      await page.evaluate((value)=>{document.documentElement.dataset.theme=value;(window as any).__pickerTest.showExtra();},theme);
      await page.locator('[data-group-id="manual"]').click();
      await page.locator('.h-picker-scroll').evaluate(node=>{node.scrollTop=node.scrollHeight;});
      const geometry=await page.evaluate(()=>{
        const sheet=document.querySelector('.h-picker-sheet')!;
        const heading=sheet.querySelector('.h-sheethead')!;
        const search=sheet.querySelector('.h-picker-search')!;
        const scroll=sheet.querySelector('.h-picker-scroll')!;
        const h=heading.getBoundingClientRect(),s=search.getBoundingClientRect(),b=scroll.getBoundingClientRect();
        return {sheetTop:sheet.getBoundingClientRect().top,headingTop:h.top,headingBottom:h.bottom,searchTop:s.top,searchBottom:s.bottom,
          bodyTop:b.top,scrollTop:scroll.scrollTop,scrollMax:scroll.scrollHeight-scroll.clientHeight,sheetScrollTop:sheet.scrollTop,
          headingHit:heading.contains(document.elementFromPoint(h.left+h.width/2,h.top+h.height/2)),
          sortHeight:sheet.querySelector('.h-picker-sort')!.getBoundingClientRect().height,
          sortPaint:parseFloat(getComputedStyle(sheet.querySelector('.h-picker-sort')!,'::before').top)*2};
      });
      expect(geometry.scrollMax).toBeGreaterThan(100);
      expect(geometry.scrollTop).toBeGreaterThan(100);
      expect(geometry.sheetScrollTop).toBe(0);
      expect(geometry.headingTop).toBeGreaterThanOrEqual(geometry.sheetTop);
      expect(geometry.searchTop).toBeGreaterThanOrEqual(geometry.headingBottom);
      expect(geometry.bodyTop).toBeGreaterThanOrEqual(geometry.searchBottom);
      expect(geometry.headingHit).toBe(true);
      expect(geometry.sortHeight).toBe(44);
      expect(geometry.sortHeight-geometry.sortPaint).toBe(36);
      await page.screenshot({path:path.join(tmpdir(),`polaris-picker-scroll-${width}-${theme}.png`)});
      await page.close();
    }
    const page=await browser.newPage({viewport:{width:320,height:420}});await page.goto(origin+'/__picker-speed');
    await page.locator('.h-pick-group').first().waitFor();
    await page.evaluate(()=>{document.documentElement.style.fontSize='32px';(window as any).__pickerTest.showExtra();});
    await page.locator('[data-group-id="manual"]').click();
    const geometry=await page.evaluate(()=>{
      const sheet=document.querySelector('.h-picker-sheet')!,search=sheet.querySelector('.h-picker-search')!,scroll=sheet.querySelector('.h-picker-scroll')!;
      return {sheetTop:sheet.getBoundingClientRect().top,searchBottom:search.getBoundingClientRect().bottom,bodyTop:scroll.getBoundingClientRect().top,bodyHeight:scroll.getBoundingClientRect().height,
        searchWidth:search.getBoundingClientRect().width,inputWidth:search.querySelector('input')!.getBoundingClientRect().width,
        closeVisible:sheet.querySelector('.m-sheet-close')!.getBoundingClientRect().bottom<=scroll.getBoundingClientRect().top};
    });
    expect(geometry.bodyTop).toBeGreaterThanOrEqual(geometry.searchBottom);
    expect(geometry.bodyHeight).toBeGreaterThan(44);
    expect(geometry.inputWidth).toBeGreaterThan(80);
    expect(geometry.closeVisible).toBe(true);
    await page.locator('.h-picker-scroll').evaluate(node=>{node.scrollTop=node.scrollHeight;});
    await expect.poll(()=>page.locator('[data-picker-node="sub-a"]').evaluateAll(([row])=>!!row&&row.getBoundingClientRect().bottom<=row.closest('.h-picker-scroll')!.getBoundingClientRect().bottom)).toBe(true);
    await page.screenshot({path:path.join(tmpdir(),'polaris-picker-scroll-320-2x-short.png')});
    await page.close();
  },60_000);
  it('renders and scrolls the production HomeScreenView inside MobileShell with the mobile CSS chain',async()=>{
    for (const variant of [{width:390,height:844,scale:1},{width:320,height:420,scale:2}]) {
      const page=await browser.newPage({viewport:{width:variant.width,height:variant.height}});
      await page.goto(origin+'/__full-home');
      await page.evaluate(scale=>{document.documentElement.dataset.theme='dark';document.documentElement.style.setProperty('--font-scale',String(scale));},variant.scale);
      const sheet=page.locator('.h-picker-sheet');await sheet.waitFor();
      await sheet.locator('[data-group-id="manual"]').click();
      // The last row is drawn a frame after the scroll that brings it near.
      await expect.poll(()=>sheet.locator('.h-picker-scroll').evaluate(node=>{node.scrollTop=node.scrollHeight;return node.querySelector('[data-picker-node="sub-a"]')!==null;})).toBe(true);
      const result=await sheet.evaluate(node=>{
        const head=node.querySelector('.h-sheethead')!,search=node.querySelector('.h-picker-search')!,body=node.querySelector('.h-picker-scroll')!;
        const h=head.getBoundingClientRect(),s=search.getBoundingClientRect(),b=body.getBoundingClientRect();
        const close=node.querySelector('.m-sheet-close')!;
        return {sheetScrollTop:node.scrollTop,bodyScrollTop:body.scrollTop,bodyMax:body.scrollHeight-body.clientHeight,
          headerHit:head.contains(document.elementFromPoint(h.left+h.width/2,h.top+h.height/2)),
          closeVisible:close.getBoundingClientRect().bottom<=b.top,searchVisible:s.bottom<=b.top,
          finalRowVisible:node.querySelector('[data-picker-node="sub-a"]')!.getBoundingClientRect().bottom<=b.bottom+1};
      });
      expect(result.sheetScrollTop).toBe(0);
      expect(result.bodyScrollTop).toBeGreaterThan(0);
      expect(result.bodyMax).toBeGreaterThan(0);
      expect(result.headerHit).toBe(true);
      expect(result.closeVisible).toBe(true);
      expect(result.searchVisible).toBe(true);
      expect(result.finalRowVisible).toBe(true);
      await page.screenshot({path:path.join(tmpdir(),`polaris-full-home-picker-${variant.width}-${variant.scale}x-dark.png`)});
      await page.close();
    }
  },60_000);
  it('terminal progress disappears immediately; late frames do not revive it and new work can start',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});await page.goto(origin+'/__picker-speed');await page.locator('.h-pick-group').first().waitFor();
    await page.evaluate(()=>{const store=(window as any).__pickerTest.store;store.getState().begin(['a','b','c'],'all');});
    await page.getByText('准备测速…',{exact:true}).waitFor();expect(await page.locator('progress').count()).toBe(0);
    await page.evaluate(()=>{const store=(window as any).__pickerTest.store;store.getState().progress({runId:'1',tested:1,ok:0,total:3});});
    await page.locator('progress').waitFor();expect(await page.locator('progress').getAttribute('value')).toBe('1');expect(await page.locator('progress').getAttribute('max')).toBe('3');
    expect(await page.locator('.m-speedtest-counts').innerText()).toContain('成功 0 · 失败 1');
    await page.getByRole('button',{name:'切换页面'}).click();expect(await page.locator('[data-speed-screen="nodes"] progress').getAttribute('value')).toBe('1');
    await page.evaluate(()=>{(window as any).__pickerTest.store.getState().done({runId:'1',outcome:'interrupted',tested:1,total:3,serverIds:['a','b','c'],pending:['b','c']});});
    await page.locator('.m-speedtest-progress').waitFor({state:'detached'});
    await page.evaluate(()=>{const s=(window as any).__pickerTest.store.getState();s.settle(s.request.token,{runId:'1',results:{a:-1},outcome:'interrupted',notInPool:[],tsNotReady:[]});s.progress({runId:'1',tested:1,ok:0,total:3});});
    expect(await page.locator('.m-speedtest-progress').count()).toBe(0);
    await page.evaluate(()=>{(window as any).__pickerTest.store.getState().begin(['a'],'current');});
    await page.getByText('准备测速…',{exact:true}).waitFor();expect(await page.locator('progress').count()).toBe(0);expect(await page.locator('.m-speedtest-counts').count()).toBe(0);
    await page.evaluate(()=>{const s=(window as any).__pickerTest.store.getState();s.progress({runId:'2',tested:0,ok:0,total:1});s.waiting('2');});
    await page.getByText('暂未收到新进度，状态待确认',{exact:true}).waitFor();expect(await page.locator('.m-speedtest-progress').innerText()).not.toContain('中断');
    await page.evaluate(()=>{(window as any).__pickerTest.store.getState().done({runId:'1',outcome:'completed',tested:3,total:3,serverIds:['a','b','c'],pending:[]});});
    expect(await page.locator('progress').getAttribute('max')).toBe('1');expect(await page.locator('progress').getAttribute('value')).toBe('0');
    await page.evaluate(()=>{(window as any).__pickerTest.store.getState().done({runId:'2',outcome:'completed',tested:1,total:1,serverIds:['a'],pending:[]});});
    await page.locator('.m-speedtest-progress').waitFor({state:'detached'});
    await page.evaluate(()=>{const s=(window as any).__pickerTest.store.getState();s.settle(s.request.token,{runId:'2',results:{a:27},outcome:'completed',notInPool:[],tsNotReady:[]});s.progress({runId:'2',tested:1,ok:1,total:1});});
    expect(await page.locator('.m-speedtest-progress').count()).toBe(0);
    expect(await page.evaluate(()=>(window as any).__pickerTest.store.getState().task.phase)).toBe('completed');
    await page.evaluate(()=>{(window as any).__pickerTest.store.getState().begin(['b'],'current');});
    await page.getByText('准备测速…',{exact:true}).waitFor();
    await page.close();
  },30_000);
  it('a running Home batch turns the button into a stop action in place, and both ends restore it',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});await page.goto(origin+'/__speed-feedback');
    const all=page.getByRole('button',{name:'全部测速'}),stop=page.getByRole('button',{name:'停止测速'});await all.waitFor();
    const before=await all.boundingBox();
    const event=(payload:unknown)=>page.evaluate(value=>(window as any).__speedFeedback.run(value),payload);
    await all.click();
    await event({runId:'3',phase:'started'});
    await stop.waitFor();
    expect(await stop.innerText()).toContain('停止');
    expect(await stop.boundingBox()).toEqual(before);
    expect(before!.height).toBeGreaterThanOrEqual(44);
    await stop.click();
    await page.waitForFunction(()=>(window as any).__speedFeedback.stopped.length===1);
    expect(await page.evaluate(()=>(window as any).__speedFeedback.stopped)).toEqual(['3']);
    expect(await stop.isDisabled()).toBe(true);
    await event({runId:'3',phase:'ended'});
    await page.evaluate(()=>(window as any).__speedFeedback.resolve({runId:'3',results:{'sub-a':26},outcome:'interrupted',notInPool:[],tsNotReady:[]}));
    await page.waitForFunction(()=>(document.querySelector('.h-latency-action[aria-label="全部测速"]') as HTMLButtonElement|null)?.disabled===false);
    expect(await page.locator('.h-latency-error').count()).toBe(0);
    expect(await all.boundingBox()).toEqual(before);
    await page.close();
  },30_000);
  it('a completed Home batch clears the previous note and renders no completion status',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});await page.goto(origin+'/__speed-feedback');
    const all=page.getByRole('button',{name:'全部测速'});await all.waitFor();
    await all.click();
    expect(await page.evaluate(()=>(window as any).__speedFeedback.calls)).toBe(1);
    await page.evaluate(()=>(window as any).__speedFeedback.resolve({runId:'1',results:{'sub-a':26},outcome:'completed',notInPool:['manual-0'],tsNotReady:[]}));
    await page.getByText('1 个节点不在运行内核的测速池中，本次已跳过',{exact:true}).waitFor();
    expect(await page.locator('.h-latency-note[role="status"]').count()).toBe(1);
    await all.click();
    expect(await page.evaluate(()=>(window as any).__speedFeedback.calls)).toBe(2);
    await page.evaluate(()=>(window as any).__speedFeedback.resolve({runId:'2',results:{'sub-a':27},outcome:'completed',notInPool:[],tsNotReady:[]}));
    await page.waitForFunction(()=>document.querySelector('.h-latency-action[aria-busy="true"]')===null);
    expect(await page.evaluate(()=>(window as any).__speedFeedback.view().feedback)).toBeNull();
    expect(await page.locator('.h-latency-note[role="status"]').count()).toBe(0);
    expect(await page.getByText('已返回',{exact:false}).count()).toBe(0);
    await page.close();
  },30_000);
  it('the live Home picker switches both sentinel exits through the receipt path and keeps its guards',async()=>{
    const page=await browser.newPage({viewport:{width:320,height:700},hasTouch:true});await page.goto(origin+'/__sentinel');
    const open=async()=>{await page.locator('.h-nodelead').click();await page.locator('.h-picker-sheet').waitFor();};
    const direct=page.locator('[data-exit-write="home-sentinel-direct"]');
    const block=page.locator('[data-exit-write="home-sentinel-block"]');
    await open();await direct.click();
    await page.waitForFunction(()=>(window as any).__sentinelTest.calls.length===1);
    await page.locator('.h-picker-sheet').waitFor({state:'detached'});
    expect(await page.evaluate(()=>(window as any).__sentinelTest.calls)).toEqual(['__direct__']);
    expect(await page.evaluate(()=>(window as any).__sentinelTest.messages.at(-1))).toEqual(['info','直连 · 已保存，正在应用连接更改']);
    await open();await direct.click();await page.locator('.h-picker-sheet').waitFor({state:'detached'});
    expect(await page.evaluate(()=>(window as any).__sentinelTest.calls)).toEqual(['__direct__']);
    await open();await block.click();
    await page.waitForFunction(()=>(window as any).__sentinelTest.calls.length===2);
    await page.locator('.h-picker-sheet').waitFor({state:'detached'});
    expect(await page.evaluate(()=>(window as any).__sentinelTest.calls)).toEqual(['__direct__','__block__']);
    expect(await page.evaluate(()=>(window as any).__sentinelTest.messages.at(-1))).toEqual(['info','阻断 · 已保存，正在应用连接更改']);
    await page.evaluate(()=>(window as any).__sentinelTest.setRouting('direct'));
    await open();
    expect(await block.getAttribute('data-disabled-reason')).toBe('');
    expect(await block.innerText()).not.toContain('当前为直连模式');
    await block.click();
    const blockHelp=page.locator('.m-info-layer');
    await blockHelp.waitFor();
    expect(await blockHelp.innerText()).toContain('当前为直连模式：全部流量都不经过代理出口，阻断不会生效');
    expect(await page.evaluate(()=>(window as any).__sentinelTest.calls)).toHaveLength(2);
    await page.keyboard.press('Escape');
    await blockHelp.waitFor({state:'detached'});
    await page.keyboard.press('Escape');
    await page.locator('.h-picker-sheet').waitFor({state:'detached'});
    await page.evaluate(()=>(window as any).__sentinelTest.clearServers());
    const all=page.getByRole('button',{name:'全部测速',exact:true});
    const currentHelp=page.locator('.h-latency-summary .m-info-trigger');
    const allHelp=all;
    await allHelp.waitFor();
    expect(await all.getAttribute('data-disabled-reason')).toBe('');
    for(const [trigger,reason] of [
      [currentHelp,'直连或阻断时不经过代理节点，无法测量节点延迟'],
      [allHelp,'无可测节点'],
    ] as const) {
      const bounds=await trigger.boundingBox();
      expect(bounds!.width).toBeGreaterThanOrEqual(44);
      expect(bounds!.height).toBeGreaterThanOrEqual(44);
      expect(bounds!.x+bounds!.width).toBeLessThanOrEqual(320);
      expect(await page.getByText(reason,{exact:true}).count()).toBe(0);
      if(trigger===currentHelp)await trigger.tap();
      else {await trigger.focus();await trigger.press('Enter');}
      const detail=page.getByRole('dialog');
      await detail.getByText(reason,{exact:true}).waitFor();
      await page.keyboard.press('Escape');
      await detail.waitFor({state:'detached'});
      await expect.poll(()=>trigger.evaluate(el=>document.activeElement===el)).toBe(true);
    }
    await page.close();
  },30_000);
  it('Home holds the node placeholder only while the config read is still loading',async()=>{
    const page=await browser.newPage({viewport:{width:320,height:700}});await page.goto(origin+'/__sentinel');
    const name=page.locator('.h-nodename');await name.filter({hasText:'Fixture node'}).waitFor();
    await page.evaluate(()=>(window as any).__sentinelTest.setStore({config:null,servers:[],configLoading:true}));
    await name.filter({hasText:'—'}).waitFor();
    await page.evaluate(()=>(window as any).__sentinelTest.setStore({configLoading:false}));
    await name.filter({hasText:'请先配置服务器'}).waitFor({timeout:5000});
    await page.close();
  });
  it('Home picks made while an earlier switch is held stay queued and the last one wins',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});await page.goto(origin+'/__sentinel');
    await page.locator('.h-nodelead').click();await page.locator('.h-picker-sheet').waitFor();
    await page.evaluate(()=>{(window as any).__sentinelTest.hold=true;});
    await page.locator('[data-exit-write="home-sentinel-direct"]').click();
    await page.locator('[data-exit-write="home-sentinel-block"]').click();
    expect(await page.evaluate(()=>(window as any).__sentinelTest.calls)).toEqual(['__direct__']);
    await page.evaluate(()=>(window as any).__sentinelTest.release());
    await page.waitForFunction(()=>(window as any).__sentinelTest.calls.length===2,undefined,{timeout:5_000});
    await page.locator('.h-picker-sheet').waitFor({state:'detached'});
    expect(await page.evaluate(()=>(window as any).__sentinelTest.calls)).toEqual(['__direct__','__block__']);
    await expect.poll(()=>page.evaluate(()=>(window as any).__sentinelTest.messages.at(-1))).toEqual(['info','阻断 · 已保存，正在应用连接更改']);
    expect(await page.evaluate(()=>(window as any).__sentinelTest.selected())).toBe('__block__');
    await page.close();
  },30_000);
  it('iOS confirms a disconnected check, preserves partial results and reuses the connected VPN without testing latency',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});
    try {
      await page.goto(origin+'/__network');
      const button=page.locator('[data-write-control="network-check"]');await button.waitFor();
      expect(await page.evaluate(()=>(window as any).__networkTest.manual)).toEqual([]);
      await button.click();
      await page.getByRole('dialog').getByRole('button',{name:'连接',exact:true}).click();
      await page.waitForFunction(()=>(window as any).__networkTest.manual.length===1);
      expect(await button.isDisabled()).toBe(true);
      expect(await page.evaluate(()=>(window as any).__networkTest.manual[0].allowStart)).toBe(true);
      expect(await page.evaluate(()=>{const n=(window as any).__networkTest;return [n.raw,n.speeds,n.mainStarts,n.mainStops];})).toEqual([[],[],0,0]);
      await page.evaluate(()=>{const n=(window as any).__networkTest;n.setStatus({running:true,mainGeneration:7,startTime:123});n.finish(null,'targetTimedOut');});
      await page.locator('[data-write-error="network-check"]').waitFor();
      const partialFailure = await page.locator('[data-write-error="network-check"]').innerText();
      expect(partialFailure).toContain('服务可用性未能检测');
      expect(partialFailure).not.toContain('targetTimedOut');
      expect(await page.evaluate(()=>{const n=(window as any).__networkTest;return [n.state().ipInfo.revision,n.speeds,n.cancels,n.mainStops];})).toEqual([5,[],[],0]);
      await page.evaluate(()=>{const n=(window as any).__networkTest;
        n.setStatus({running:false,mainGeneration:7,iosSystemVpn:'ready',iosMeasurement:{serverId:'node-a',epoch:'restored-session'}});
      });
      await button.click();
      await page.waitForFunction(()=>(window as any).__networkTest.manual.length===2);
      expect(await page.getByRole('dialog').count()).toBe(0);
      expect(await page.evaluate(()=>(window as any).__networkTest.manual[1].allowStart)).toBe(false);
      await page.getByRole('button',{name:'当前测速',exact:true}).click();
      await page.waitForFunction(()=>(window as any).__networkTest.speeds.length===1);
      expect(await page.getByRole('dialog').count()).toBe(0);
      await page.evaluate(()=>(window as any).__networkTest.finish(null,null));
      await page.locator('.h-check-time').waitFor();
      await page.getByText('198.51.100.5',{exact:true}).waitFor();
      await page.evaluate(()=>(window as any).__networkTest.leave());
      await button.waitFor({state:'detached'});
      await page.evaluate(()=>(window as any).__networkTest.reopen());
      await page.locator('.h-check-time').waitFor();
      await page.evaluate(()=>{const n=(window as any).__networkTest;
        n.setStatus({running:false,mainGeneration:7,iosSystemVpn:'ready'});
      });
      await page.getByText('198.51.100.5',{exact:true}).waitFor({state:'detached'});
      expect(await page.locator('.h-check-time').count(),'an unresolved recapture keeps the last unlock result').toBe(1);
      await page.evaluate(()=>{const n=(window as any).__networkTest;
        n.setStatus({running:false,mainGeneration:7,iosSystemVpn:'ready',iosMeasurement:{serverId:'node-a',epoch:'restored-session'}});
      });
      await page.getByText('198.51.100.5',{exact:true}).waitFor();
      expect(await page.locator('.h-check-time').count()).toBe(1);
      await page.evaluate(()=>{const n=(window as any).__networkTest;
        n.setStatus({running:false,mainGeneration:7,iosSystemVpn:'ready',iosMeasurement:{serverId:'node-a',epoch:'replacement'}});
      });
      await page.locator('.h-check-time').waitFor({state:'detached'});
      expect(await page.getByText('198.51.100.5',{exact:true}).count()).toBe(0);
      await button.click();
      await page.waitForFunction(()=>(window as any).__networkTest.manual.length===3);
      await page.evaluate(()=>{const n=(window as any).__networkTest;
        n.setStatus({running:false,mainGeneration:7,iosSystemVpn:'ready',iosMeasurement:{serverId:'node-a',epoch:'third'}});
        n.finish(null,null,{mainGeneration:7,iosMeasurementEpoch:'third'});
      });
      await page.waitForFunction(()=>document.querySelector('[data-write-control="network-check"]')?.getAttribute('aria-busy')!=='true');
      expect(await page.locator('.h-check-time').count()).toBe(0);
      expect(await page.getByText('198.51.100.5',{exact:true}).count()).toBe(0);
      expect(await page.evaluate(()=>{const n=(window as any).__networkTest;
        return [n.manual.map((x: { allowStart: boolean })=>x.allowStart),n.mainStarts,n.mainStops,n.state().proxyStatus.running];
      })).toEqual([[true,false,false],0,0,false]);
    } finally {await page.close();}
  },30_000);
  it('iOS speed tests every node of a reopened VPN from Home and Nodes, or states why it cannot',async()=>{
    for(const surface of ['home','nodes']) {
      const page=await browser.newPage({viewport:{width:390,height:844}});
      try {
        await page.goto(origin+'/__network?surface='+surface);
        await page.waitForFunction(()=>!!(window as any).__networkTest);
        const adopt=(measurement: object|undefined)=>page.evaluate(value=>(window as any).__networkTest.setStatus({
          running:false,mainGeneration:7,iosSystemVpn:'ready',iosMeasurement:value,
        }),measurement);
        const all=page.getByRole('button',{name:'全部测速',exact:true});
        await adopt({serverId:'node-a',epoch:'adopted',pool:false});
        await all.click();
        await page.getByRole('dialog').getByText('本次仅可测试当前出口').waitFor();
        expect(await page.getByText('代理未运行').count()).toBe(0);
        await page.keyboard.press('Escape');
        await page.getByRole('dialog').waitFor({state:'detached'});
        await adopt({serverId:'node-a',epoch:'adopted',pool:true});
        await all.click();
        await page.waitForFunction(()=>(window as any).__networkTest.speeds.length===1);
        expect(await page.evaluate(()=>{const n=(window as any).__networkTest;return [n.speeds,n.mainStarts];})).toEqual([[['node-a']],0]);
        expect(await page.getByRole('dialog').count()).toBe(0);
      } finally {await page.close();}
    }
  },30_000);
  it('iOS network results and cleanup stay with their own tunnel and unlock request',async()=>{
    for(const mutation of ['stop','observed-stop','generation','selection','newer-unlock']) {
      const page=await browser.newPage({viewport:{width:390,height:844}});
      try {
        await page.goto(origin+'/__network');
        await page.waitForFunction(() => !!(window as any).__networkTest);
        const needsConsent = mutation==='generation' || mutation==='selection';
        if(!needsConsent) {
          await page.evaluate(observed=>(window as any).__networkTest.setStatus(observed ? {
            running:false,mainGeneration:7,iosSystemVpn:'ready',
            iosMeasurement:{serverId:'node-a',epoch:'observed-before-stop'},
          } : {running:true,mainGeneration:7,startTime:123}), mutation==='observed-stop');
        }
        const button=page.locator('[data-write-control="network-check"]');await button.click();
        if(needsConsent) await page.getByRole('dialog').getByRole('button',{name:'连接',exact:true}).click();
        await page.waitForFunction(()=>(window as any).__networkTest.manual.length===1);
        await page.evaluate(kind=>{const n=(window as any).__networkTest;
          const running=kind!=='stop'&&kind!=='observed-stop';
          n.setStatus({running,mainGeneration:kind==='generation'?8:7,startTime:running?123:undefined});
          if(kind==='selection')n.setSelection('other-node');
          if(kind==='newer-unlock')n.setUnlock({running:true,results:{netflix:{status:'ok'}}});
          n.finish(null,null);
        },mutation);
        if(mutation==='newer-unlock') {
          await page.waitForFunction(()=>(window as any).__networkTest.state().ipInfo.revision===5);
          await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
          expect(await page.evaluate(()=>(window as any).__networkTest.state().unlock)).toMatchObject({
            running:true,checkedAt:null,results:{netflix:{status:'ok'}},
          });
        } else {
          await page.waitForFunction(()=>document.querySelector('[data-write-control="network-check"]')?.getAttribute('aria-busy')!=='true');
          expect(await page.evaluate(()=>{const n=(window as any).__networkTest;
            return [n.state().ipInfo.revision,n.state().unlock.checkedAt,n.speeds,n.mainStarts,n.mainStops];
          })).toEqual([0,null,[],0,0]);
          expect(await page.locator('.h-check-time').count()).toBe(0);
        }
        if(mutation==='selection')expect(await page.evaluate(()=>(window as any).__networkTest.cancels)).toHaveLength(1);
      } finally {await page.close();}
    }
  },30_000);
  it('iOS home and activity display only frames from the verified read-only session', async () => {
    for (const surface of ['home', 'connections']) {
      const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
      page.setDefaultTimeout(6500);
      try {
        const activity = surface === 'connections';
        await page.goto(origin + '/__network?surface=' + surface + (activity ? '' : '&cold'));
        if (activity) {
          await page.getByRole('tab', { name: '活动', exact: true }).click();
          await page.waitForFunction(() => !!(window as any).__networkTest.topics.detail);
        } else {
          await page.locator('.h-runchip.s-checking').waitFor();
          await page.evaluate(() => {
            const n = (window as any).__networkTest;
            // The native owner is already live. Its unchanged baseline is emitted
            // only when the UI requests a fresh detail subscription.
            n.detailBaseline = { generation: 7, sequence: 1, reset: true, at: Date.now(),
              connections: [{ id: 'warm', chains: ['warm'], rule: 'proxy', upload: 50, download: 150,
                metadata: { host: 'warm.example' } }] };
            n.topics.detail?.(n.detailBaseline);
          });
        }
        const setStatus = (phase: string, epoch?: string) => page.evaluate(({ phase, epoch }) => {
          const n = (window as any).__networkTest;
          n.setStatus({ running: phase === 'running', mainGeneration: 7,
            startTime: phase === 'running' ? 123 : undefined, iosSystemVpn: phase === 'stopped' || phase === 'running' ? undefined : phase,
            iosMeasurement: epoch === undefined ? undefined : { epoch, serverId: 'node-a' } });
        }, { phase, epoch });
        const emit = (name: string, epoch?: string) => page.evaluate(({ name, epoch }) => {
          const n = (window as any).__networkTest;
          const at = Date.now();
          if (name !== 'warm' || !n.detailBaseline) n.topics.detail?.({ iosMeasurementEpoch: epoch, generation: 7, sequence: 1, reset: true, at,
            connections: [{ id: name, chains: [name], rule: 'proxy', upload: 50, download: 150,
              metadata: { host: name + '.example' } }] });
          for (const tick of [1, 2, 3]) n.topics.stats?.({
            iosMeasurementEpoch: epoch, totalDownload: tick * 1_000, totalUpload: tick * 400, activeConnections: 1,
            trafficSample: { generation: 7, monotonicMs: tick * 1000, reprime: tick === 1 },
          });
        }, { name, epoch });
        const visible = (name: string) => activity
          ? page.locator('[data-conn-row="' + name + '"]')
          : page.locator('.h-legendname').filter({ hasText: name });
        await setStatus('running');
        await page.waitForFunction(() => !!(window as any).__networkTest.topics.detail);
        await emit('warm');
        await visible('warm').waitFor();
        await page.evaluate(() => { (window as any).__networkTest.detailBaseline = null; });
        if (activity) await page.locator('.mc-row-x').waitFor();
        else await page.locator('.h-series.dn').waitFor({ state: 'attached' });

        await setStatus('unavailable');
        await visible('warm').waitFor({ state: 'detached' });
        await emit('stale-warm');
        expect(await visible('stale-warm').count()).toBe(0);
        await setStatus('ready', 'epoch-a');
        await page.waitForFunction(() => (window as any).__networkTest.subscribes.detail >= 2);
        await emit('other-scope', 'old-epoch');
        expect(await visible('other-scope').count()).toBe(0);
        if (!activity) expect(await page.locator('.h-series.dn').count()).toBe(0);
        await emit('cold-a', 'epoch-a');
        await visible('cold-a').waitFor();
        if (activity) {
          expect(await page.locator('.mc-row-x').count()).toBe(0);
          await page.locator('.mc-row-more').click();
          const menu = page.getByRole('dialog');
          expect(await menu.getByText('关闭连接', { exact: true }).count()).toBe(0);
          await page.keyboard.press('Escape');
          expect(await page.evaluate(() => (window as any).__networkTest.closes)).toEqual([]);
        } else {
          await page.locator('.h-series.dn').waitFor({ state: 'attached' });
          expect(await page.locator('.h-hostrow.act').count()).toBe(0);
          await page.evaluate(() => (window as any).__networkTest.setIpInfo({
            revision: 1, iosMeasurementEpoch: 'epoch-a', proxy: { ip: '198.51.100.8' }, direct: null, updatedAt: 123,
          }));
          await page.getByText('198.51.100.8', { exact: true }).waitFor();
        }
        await setStatus('ready', 'epoch-b');
        await visible('cold-a').waitFor({ state: 'detached' });
        expect(await page.getByText('198.51.100.8', { exact: true }).count()).toBe(0);
        await page.waitForFunction(() => (window as any).__networkTest.subscribes.detail >= 3);
        await emit('late-a', 'epoch-a');
        expect(await visible('late-a').count()).toBe(0);
        if (!activity) expect(await page.locator('.h-series.dn').count()).toBe(0);
        await emit('cold-b', 'epoch-b');
        await visible('cold-b').waitFor();
        await setStatus('stopped');
        await visible('cold-b').waitFor({ state: 'detached' });
        expect(await page.locator('.h-series.dn').count()).toBe(0);
      } finally { await page.close(); }
    }
  }, 30_000);
  it('rehydrates the iOS traffic chart across background gaps and a reopened Home', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await page.goto(origin + '/__network?cold');
      await page.locator('.h-runchip.s-checking').waitFor();
      const emit = (nowMonotonicMs: number, rows: number[][], sourceEpoch = 'provider-a', iosMeasurementEpoch?: string, first = false) =>
        page.evaluate(({ nowMonotonicMs, rows, sourceEpoch, iosMeasurementEpoch, first }) => {
          const net = (window as any).__networkTest;
          const frame = {
            iosMeasurementEpoch,
            trafficHistory: {
              generation: 7, sourceEpoch, nowMonotonicMs,
              samples: rows.map(([sequence, monotonicMs, totalDownload]) => ({
                sequence, monotonicMs, observedAtMs: 1750000000000 + monotonicMs,
                totalUpload: totalDownload / 2, totalDownload, reprime: sequence === 1,
              })),
            },
          };
          // A premature subscriber would consume the only full provider window.
          if (first && !net.topics.stats) net.statsBaseline = frame;
          else net.topics.stats(frame);
        }, { nowMonotonicMs, rows, sourceEpoch, iosMeasurementEpoch, first });
      const curve = page.locator('.h-series.dn');
      const rate = (text: string) => page.waitForFunction(text => document.querySelector('.h-rate.dn')?.textContent?.includes(text), text, { timeout: 5_000 });
      await emit(12_000, [[1, 10000, 0], [2, 11000, 200], [3, 12000, 400]], 'provider-a', undefined, true);
      await page.evaluate(() => (window as any).__networkTest.setStatus({ running: true, mainGeneration: 7, startTime: 123 }));
      await rate('200 B/s');
      await emit(15_000, [[3, 12000, 400], [4, 13000, 700], [5, 14000, 1000], [6, 15000, 1300]]);
      await rate('300 B/s');
      expect((await curve.getAttribute('d'))?.match(/M /g)).toHaveLength(1);

      await emit(23_000, [[7, 23000, 9000]]);
      await rate('—');
      expect(await curve.count()).toBe(1);
      await emit(25_000, [[8, 24000, 9400], [9, 25000, 9800]]);
      await rate('400 B/s');
      const separated = await curve.getAttribute('d');
      expect(separated?.match(/M /g)).toHaveLength(2);
      await page.evaluate(() => (window as any).__networkTest.leave());
      await curve.waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__networkTest.reopen());
      await page.waitForFunction(() => (window as any).__networkTest.subscribes.stats === 2);
      // The reopened chart waits for a fresh frame without collapsing the card.
      const chartCard = page.locator("[data-home-card='traffic-chart']");
      const waitingHeight = (await chartCard.boundingBox())!.height;
      expect(await curve.count()).toBe(0);
      await emit(25_000, [[9, 25000, 9800]]);
      await rate('400 B/s');
      expect(await curve.getAttribute('d')).toBe(separated);
      expect((await chartCard.boundingBox())!.height).toBe(waitingHeight);

      await page.evaluate(() => (window as any).__networkTest.setStatus({
        running: false, mainGeneration: 7, iosSystemVpn: 'starting',
      }));
      await curve.waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__networkTest.setStatus({
        running: false, mainGeneration: 7, iosSystemVpn: 'ready',
        iosMeasurement: { epoch: 'observed-home', serverId: 'node-a' },
      }));
      await page.waitForFunction(() => (window as any).__networkTest.subscribes.stats === 3);
      await emit(26_000, [[10, 26000, 9900]]);
      expect(await curve.count()).toBe(0);
      await emit(26_000, [[10, 26000, 10200]], 'provider-a', 'observed-home');
      await rate('400 B/s');
      expect((await curve.getAttribute('d'))?.match(/M /g)).toHaveLength(2);

      await emit(87_000, [], 'provider-a', 'observed-home');
      await curve.waitFor({ state: 'detached' });
      await rate('—');
      await page.clock.install();
      await emit(89_000, [[1, 87000, 0], [2, 88000, 500], [3, 89000, 1000]], 'provider-b', 'observed-home');
      await rate('500 B/s');
      // An IPC error delivers no window. Already measured points expire even if
      // the VPN remains connected throughout the outage.
      await page.clock.fastForward(3_000);
      await rate('—');
      expect(await curve.count()).toBe(1);
      await page.clock.fastForward(60_000);
      await curve.waitFor({ state: 'detached', timeout: 3_000 });
      await emit(155_000, [[4, 153000, 1300], [5, 154000, 1500], [6, 155000, 1700]], 'provider-b', 'observed-home');
      await rate('200 B/s');
      expect((await curve.getAttribute('d'))?.match(/M /g)).toHaveLength(1);
      await page.evaluate(() => (window as any).__networkTest.topics.stats({
        uploadSpeed: 0, downloadSpeed: 0, totalDownload: 0, totalUpload: 0, trafficSample: null,
        iosMeasurementEpoch: 'observed-home',
      }));
      await curve.waitFor({ state: 'detached' });
      await page.evaluate(() => (window as any).__networkTest.setStatus({ running: false, mainGeneration: 8 }));
      await curve.waitFor({ state: 'detached' });
      await rate('—');
    } finally {
      await page.close();
    }
  }, 30_000);
  it('Android disconnected manual network entry keeps the existing independent IP/unlock behavior',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});
    try {
      await page.goto(origin+'/__network?os=android');
      await page.locator('[data-write-control="network-check"]').click();
      await page.waitForFunction(()=>(window as any).__networkTest.raw.length===2);
      expect(await page.evaluate(()=>{const n=(window as any).__networkTest;return [n.manual,n.raw,n.speeds,n.mainStarts,n.mainStops];})).toEqual([[],['ip','unlock'],[],0,0]);
    } finally {await page.close();}
  },30_000);
  it.each(['desktop','android','ios'])('%s background or cooling service checks leave latency available without reentry',async surface=>{
    const page=await browser.newPage({viewport:{width:surface==='desktop'?1100:390,height:844}});
    page.setDefaultTimeout(7000);
    try {
      await page.goto(origin+'/__network?surface='+surface+'&os='+surface);
      const button=page.locator(surface==='desktop'?'#network-check-radar':'[data-write-control="network-check"]');
      await button.waitFor();
      await page.evaluate(()=>{const n=(window as any).__networkTest;n.hold=true;n.setStatus({running:true,mainGeneration:7,startTime:123});n.setUnlock({running:false,lastRunAt:Date.now()});});
      if(surface==='desktop') {
        await page.waitForFunction(()=>!!document.querySelector('[data-tip*="冷却"], [title*="冷却"]'));
      } else {
        await page.getByRole('button',{name:'查看网络检测说明',exact:true}).click();
        const help=page.getByRole('dialog',{name:'网络检测',exact:true});
        await help.getByText('检测出口 IP 和服务可用性。两次检测至少间隔 15 秒。',{exact:true}).waitFor();
        await page.keyboard.press('Escape');
        await help.waitFor({state:'detached'});
      }
      for(const background of [false,true]) {
        if(background)await page.evaluate(()=>(window as any).__networkTest.setUnlock({running:true,lastRunAt:null}));
        const speed=surface==='desktop'?button:page.getByRole('button',{name:'当前测速',exact:true});
        if(surface!=='desktop')expect(await button.isDisabled()).toBe(true);
        expect(await speed.isDisabled()).toBe(false);
        await speed.evaluate(el=>{(el as HTMLButtonElement).click();(el as HTMLButtonElement).click();});
        const count=background?2:1;
        await page.waitForFunction(expected=>(window as any).__networkTest.speeds.length===expected,count);
        if(surface!=='desktop')expect(await page.locator('.h-exit-address').innerText()).toBe(surface==='ios'?'—':'未检测');
        expect(await button.isDisabled()).toBe(true);
        expect(await page.evaluate(()=>{const n=(window as any).__networkTest;return [n.manual,n.raw,n.cancels];})).toEqual([[],[],[]]);
        await page.evaluate(()=>(window as any).__networkTest.release('speed'));
        await expect.poll(()=>speed.isDisabled()).toBe(false);
      }
      expect(await page.evaluate(()=>(window as any).__networkTest.state().unlock.running)).toBe(true);
    } finally {await page.close();}
  },30_000);
  it.each(['desktop','android'])('%s network check stays busy for its own requests',async surface=>{
    const page=await browser.newPage({viewport:{width:surface==='desktop'?1100:390,height:844}});
    page.setDefaultTimeout(7000);
    const selector=surface==='desktop'?'#network-check-radar':'[data-write-control="network-check"]';
    try {
      await page.goto(origin+'/__network?surface='+surface+'&os=android');
      const button=page.locator(selector);await button.waitFor();
      await page.evaluate(()=>{const n=(window as any).__networkTest;n.hold=true;n.setStatus({running:true,mainGeneration:7,startTime:123});n.setUnlock({running:false,lastRunAt:Date.now()-15_001});});
      await button.evaluate(el=>{(el as HTMLButtonElement).click();(el as HTMLButtonElement).click();});
      await page.waitForFunction(()=>(window as any).__networkTest.raw.length===2);
      if(surface==='android') {
        expect(await page.evaluate(()=>(window as any).__networkTest.speeds)).toEqual([]);
        await page.getByRole('button',{name:'当前测速',exact:true}).click();
      }
      await page.waitForFunction(()=>(window as any).__networkTest.speeds.length===1);
      await page.evaluate(()=>{const n=(window as any).__networkTest;n.release('speed');n.release('unlock');});
      expect(await button.isDisabled()).toBe(true);
      if(surface==='desktop') {
        await page.locator('#node-trigger').click();
        expect(await page.locator('#node-menu').getByRole('button',{name:'全部测速',exact:true}).isDisabled()).toBe(true);
        await page.locator('#node-trigger').click();
      }
      await button.evaluate(el=>(el as HTMLButtonElement).click());
      expect(await page.evaluate(()=>{const n=(window as any).__networkTest;return [n.raw.length,n.speeds.length,n.cancels.length];})).toEqual([2,1,0]);
      await page.evaluate(()=>(window as any).__networkTest.release('ip'));
      if(surface==='android') {
        await expect.poll(()=>page.evaluate(()=>(window as any).__networkTest.state().ipInfo.revision)).toBe(5);
        expect(await page.getByRole('button',{name:'当前测速',exact:true}).isEnabled()).toBe(true);
        return;
      }
      await page.waitForFunction(selector=>!(document.querySelector(selector) as HTMLButtonElement).disabled,selector);
      await button.click();
      await page.waitForFunction(()=>(window as any).__networkTest.speeds.length===2);
      expect(await page.evaluate(()=>(window as any).__networkTest.raw)).toEqual(['ip','unlock']);
      await page.evaluate(()=>(window as any).__networkTest.release('speed'));
      await page.waitForFunction(selector=>!(document.querySelector(selector) as HTMLButtonElement).disabled,selector);
    } finally {await page.close();}
  },30_000);
  it('a rejected exact network cancellation remains visible globally after Home has left',async()=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});
    try {
      await page.goto(origin+'/__network');
      await page.locator('[data-write-control="network-check"]').click();
      await page.getByRole('dialog').getByRole('button',{name:'连接',exact:true}).click();
      await page.waitForFunction(()=>(window as any).__networkTest.manual.length===1);
      await page.evaluate(()=>(window as any).__networkTest.leave());
      await page.getByText('Other screen',{exact:true}).waitFor();
      await page.waitForFunction(()=>!!(window as any).__networkTest.cancelReject);
      await page.evaluate(()=>(window as any).__networkTest.cancelReject(new Error('private cancellation diagnostic')));
      await page.locator('.m-toast').filter({hasText:'未能取消这次操作，请重试。'}).waitFor();
      const requestId=await page.evaluate(()=>(window as any).__networkTest.requestId as string);
      expect(await page.evaluate(()=>{const n=(window as any).__networkTest;return [n.cancels,n.mainStops];})).toEqual([[requestId],0]);
      expect(await page.locator('[data-write-control="network-check"]').count()).toBe(0);
    } finally {await page.close();}
  },30_000);
  it.each(['home','nodes'])('%s auth warning only opens the active bound request URL on iOS; terminal and legacy STATUS open fresh panels',async screen=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});
    try {
      await page.goto(origin+'/__auth-warning?screen='+screen);
      const button=page.locator(screen==='home'?'.h-noticeact':'.mn-notice-act');await button.waitFor();
      await button.click();
      expect(await page.evaluate(()=>(window as any).__authWarning.opens)).toEqual([]);
      expect(await page.evaluate(()=>(window as any).__authWarning.panels().at(-1))).toMatchObject({kind:'ts-login',serverId:'node-a'});
      await page.evaluate(()=>{const a=(window as any).__authWarning;a.reset();a.attempt('awaitingAuth','https://login.example/bound-B');});
      await button.click();
      expect(await page.evaluate(()=>(window as any).__authWarning.opens)).toEqual(['https://login.example/bound-B']);
      for(const phase of ['cancelled','timedOut','failed']) {
        await page.evaluate(p=>{const a=(window as any).__authWarning;a.reset();a.attempt(p,'https://login.example/bound-B');},phase);
        await button.click();
        expect(await page.evaluate(()=>(window as any).__authWarning.opens)).toEqual([]);
        expect(await page.evaluate(()=>(window as any).__authWarning.panels().at(-1))).toMatchObject({kind:'ts-login',serverId:'node-a'});
      }
    } finally {await page.close();}
  },30_000);
  it.each(['home','nodes'])('%s auth warning preserves Android legacy STATUS URL with no attempt',async screen=>{
    const page=await browser.newPage({viewport:{width:390,height:844}});
    try {
      await page.goto(origin+'/__auth-warning?os=android&screen='+screen);
      await page.locator(screen==='home'?'.h-noticeact':'.mn-notice-act').click();
      expect(await page.evaluate(()=>(window as any).__authWarning.opens)).toEqual(['https://login.example/status-A']);
      expect(await page.evaluate(()=>(window as any).__authWarning.panels())).toEqual([]);
    } finally {await page.close();}
  },30_000);
});
