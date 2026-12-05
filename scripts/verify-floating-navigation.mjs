// Verify the built mobile entry against synthetic Android viewport reports, never a real VPN.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { serve } from './capture-screenshots.mjs';
const require = createRequire(new URL('../ui/package.json', import.meta.url));
const {chromium}=require('@playwright/test');
const server = await serve(undefined, 0);
const port = server.address().port;
const browser = await chromium.launch({ executablePath: process.env.POLARIS_TEST_CHROMIUM_PATH });
try {
  for(const [width,height,side,hinge,theme,lang,expected] of [
    [667,390,'left',null,'light','zh-CN',true],
    [844,390,'right',null,'dark','fa',true],
    [920,680,'left',460,'light','zh-CN',true],
    [960,720,'left',null,'dark','zh-CN',true],
    [900,820,null,'tabletop','dark','zh-CN',true],
    [620,360,'left',null,'light','zh-CN',true],
    [390,680,null,null,'dark','zh-CN',true],
    [320,680,null,null,'light','zh-TW',true],
    [390,680,null,null,'light','en-US',true],
    [390,680,null,null,'dark','ru',true],
    [360,280,null,null,'light','zh-CN',false],
  ]){
    const page=await browser.newPage({viewport:{width,height},hasTouch:true,isMobile:true});
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    await page.addInitScript(({width,height,side,hinge,theme,lang})=>{
      localStorage.setItem('polaris.language', lang);
      const fake={
        config_get:{servers:[],proxyMode:'smart',proxyModeType:'tun',uiTheme:theme,language:lang},
        proxy_get_status:{running:false},config_get_privacy_mode:false,
        server_identity_conflicts:{version:'fixture',groups:[]},
      };
      window.__TAURI_INTERNALS__={
        invoke:async cmd=>({success:true,data:fake[cmd]}),
        transformCallback:cb=>{const id=Math.random();window[id]=cb;return id;},
      };
      window.isTauri=true;
      window.__TAURI_OS_PLUGIN_INTERNALS__={platform:'android'};
      window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener:()=>Promise.resolve()};
      window.__polarisAndroidViewport={sequence:1,value:{
        width,height,top:5,bottom:side?8:16,left:side==='right'?18:0,right:side==='left'?18:0,
        windowAspectRatio:width/height,reservedRegions:hinge==='tabletop'?[{kind:'division',x:0,y:406,width,height:8,orientation:'horizontal'}]:hinge?[{kind:'division',x:hinge,y:0,width:12,height,orientation:'vertical'}]:[],
      }};
    },{width,height,side,hinge,theme,lang});
    await page.goto(`http://127.0.0.1:${port}/mobile.html`);
    await page.locator('.m-nav').waitFor();
    await page.evaluate(({side})=>{document.documentElement.style.setProperty("--safe-l",side==="right"?"18px":"0px");document.documentElement.style.setProperty("--safe-r",side==="left"?"18px":"0px");window.dispatchEvent(new Event("polaris-android-viewport-change"));},{side});
    await page.waitForFunction(lang => document.documentElement.lang === lang, lang);
    assert.equal(await page.locator('html').getAttribute('dir'), lang === 'fa' ? 'rtl' : 'ltr');
    const launcher=page.locator('.floating-actions-trigger');
    if(!expected){
      assert.equal(await launcher.count(),0);
      assert.equal(await page.locator('.h-route-option').count(),3);
      console.log(width,height,'inline fallback');
      await page.close();
      continue;
    }
    await launcher.click({timeout:3000}).catch(async e=>{console.log(await page.evaluate(()=>({html:{...document.documentElement.dataset}, nav:document.querySelector(".m-nav")?.getBoundingClientRect().toJSON(), viewport:document.querySelector(".m-screen-viewport")?.getBoundingClientRect().toJSON(), pending:document.querySelector(".m-pending-slot")?.innerHTML, page:document.querySelector(".m-page")?.firstElementChild?.className,tap:getComputedStyle(document.documentElement).getPropertyValue("--tap-min")})),errors);throw e});
    const panel=page.locator('.floating-actions-panel[data-expanded=true]');
    await panel.waitFor();
    const dims=await page.evaluate(()=>{
      const r=s=>{const {x,y,left,right,top,bottom,width,height}=document.querySelector(s).getBoundingClientRect();return{x,y,left,right,top,bottom,width,height}};
      return {side:document.documentElement.dataset.mobileNavigationRail,posture:document.documentElement.dataset.foldPosture,
        nav:r('.m-nav'),tabs:r('.m-nav-tabs'),viewport:r('.m-screen-viewport'),
        trigger:r('.floating-actions-trigger'),panel:r('.floating-actions-panel'),scroll:document.querySelector('.m-scroll').scrollTop};
    });
    assert.equal(dims.side??null,side);
    assert.ok(dims.trigger.left>=0 && dims.trigger.right<=width+.5 && dims.trigger.bottom<=height+.5,JSON.stringify(dims));
    assert.ok(dims.panel.left>=0 && dims.panel.right<=width+.5 && dims.panel.top>=0 && dims.panel.bottom<=height+.5,JSON.stringify(dims));
    if(side){
      assert.ok(dims.trigger.top>=dims.tabs.bottom,JSON.stringify(dims));
      assert.ok(side==='left'? dims.panel.left>=dims.trigger.right:dims.panel.right<=dims.trigger.left,JSON.stringify(dims));
    }
    if(typeof hinge==='number') assert.ok(dims.panel.right<=hinge,JSON.stringify(dims));
    if(hinge==='tabletop') {
      assert.equal(dims.posture,'tabletop');
      assert.ok(dims.viewport.bottom<=406 && dims.nav.top>=414 && dims.trigger.top>=414 && dims.panel.top>=414,JSON.stringify(dims));
    }
    await launcher.press('Escape');
    await panel.waitFor({state:'hidden'});
    assert.equal(await page.locator('.m-scroll').evaluate(e=>e.scrollTop),dims.scroll);
    assert.deepEqual(errors,[]);
    console.log(width, height, side ?? 'bottom', hinge ?? 'flat', theme, lang, 'panel', Math.round(dims.panel.left), Math.round(dims.panel.right));
    await page.close();
  }
} finally {await browser.close();server.close();}
