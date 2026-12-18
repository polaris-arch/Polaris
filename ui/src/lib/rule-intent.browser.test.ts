import path from 'node:path';
import { chromium, type Browser } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
const root = path.resolve(import.meta.dirname, '../..');
const entry = `
import React from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { RuleDialog } from '/src/components/dialogs/RuleDialog';
import { useDialogStore } from '/src/components/dialogs/dialog-store';
import { RulesScreen } from '/src/components/screens/rules/RulesScreen';
import { MobileHomeScreen } from '/src/mobile/home/MobileHomeScreen';
import { MobileConnectionsScreen } from '/src/mobile/connections/MobileConnectionsScreen';
import { ruleAppendTargets } from '/src/components/dialogs/rule-append';
import { refreshConfig, useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { setToastImpl } from '/src/lib/error-handler';
import { api, IpcError } from '/src/ipc';
import i18n, { i18nReady } from '/src/i18n';
import '/src/styles/index.css';
await i18nReady; await i18n.changeLanguage('en-US');
const params = new URLSearchParams(location.search);
const plane = params.get('plane') === 'dns' ? 'dns' : 'route';
const mode = params.get('mode') ?? 'list';
const collection = plane === 'dns' ? 'dnsRules' : 'trafficRules';
const rule = { id:'r',type:'domain',values:['a.example'],action:'proxy',enabled:true,remarks:'Original rule',
 ...(plane==='dns'?{effects:{dns:{enabled:true,action:{type:'fakeIp'}}}}:{}) };
const config = { servers:[], subscriptions:[], trafficRules:plane==='route'?[rule]:[], dnsRules:plane==='dns'?[rule]:[],
  dnsServers:[], dnsServerGroups:[], networkProfiles:[], appRules:[], customRules:[], regionRouting:{}, tunConfig:{}, dnsConfig:{} };
const subject={kind:'domain',type:'domain',value:'b.example'};
let disk = config;
const test = window.__n1 = { calls:[], saves:[], notices:[], subject, rule, target:ruleAppendTargets([rule],subject)[0],
 conflictText:i18n.t('home.pendingHotConflict'), draftBlockedText:i18n.t('home.stagedOnlyBlocked'),
 entries:()=>useStagedConfigStore.getState().entries };
setToastImpl({ error:(message)=>test.notices.push(message), warning:(_message,opts)=>test.notices.push(opts?.description) });
for (const group of Object.values(api)) if(group && typeof group==='object') for(const key of Object.keys(group)) {
 if(typeof group[key]==='function') group[key]=key.startsWith('on')?()=>()=>{}:async()=>null;
}
api.config.onChangedReady=async()=>()=>{};
api.config.get=async()=>disk;
api.config.save=async(...args)=>{test.saves.push(args);return {status:'needsManual'};};
api.ruleResources.list=async()=>[];
api.rules.delete=async(...args)=>{
  test.calls.push(args);
  if(test.lateConflict) throw new IpcError('rules_delete','Rule changed; reopen and retry','RULE_CONFLICT');
};
api.rules.update=async(...args)=>{test.calls.push(args);if(test.race)throw new Error('RULE_CONFLICT');};
useAppStore.setState({config,rules:config.trafficRules,dnsRules:config.dnsRules,servers:[],loadConfig:async()=>{},proxyStatus:{running:false},privacyMode:false});
useStagedConfigStore.setState({enabled:false,entries:[],baseline:config});
test.replaceRule=(snapshot)=>flushSync(()=>{
  const rules=[snapshot];
  disk={...config,[collection]:rules};
  useAppStore.setState({config:disk,[plane==='dns'?'dnsRules':'rules']:rules});
});
test.change=()=>test.replaceRule({...rule,remarks:'Changed rule'});
test.staged=()=>{useAppStore.setState({proxyStatus:{running:true}});useStagedConfigStore.setState({enabled:true});useStagedConfigStore.getState().hydrate(disk);};
test.editStaged=()=>useStagedConfigStore.getState().stage({id:'rule:r',kind:'rule',label:'edit',entityPath:[collection,'r'],nextValue:{...rule,remarks:'staged change'}});
if (mode === 'home' && params.has('append-removal')) {
  const first = { type: 'domain', values: [...rule.values, subject.value] };
  const compound = params.get('append-removal') === 'compound';
  const conditions = compound ? [first, {type:'port',values:['443']}] : undefined;
  const saved = {...rule, ...first, enabled: !compound, conditions, combineMode: compound ? 'and' : undefined};
  const draft = {...saved, values: rule.values, conditions: conditions && [{...first, values: rule.values}, conditions[1]]};
  test.replaceRule(saved);
  test.staged();
  test.withDiskRules = present => useAppStore.setState({config: present ? disk : {...disk, trafficRules: undefined}});
  test.stageRemoval = () => useStagedConfigStore.getState().stage({id:'rule:r',kind:'rule',label:'remove',entityPath:[collection,'r'],nextValue:draft});
  test.undoRemoval = () => useStagedConfigStore.getState().revert('rule:r');
  test.publishRemoval = async () => {
    disk = {...disk, trafficRules: [draft]};
    await refreshConfig({fresh: true});
    test.undoRemoval();
  };
  test.submitCount = 0;
  const submit = useStagedConfigStore.getState().submit;
  useStagedConfigStore.setState({submit: (...args) => { test.submitCount += 1; return submit(...args); }});
  test.attemptAppendWithReadback = () => {
    const append = test.append;
    test.withDiskRules(true);
    append(ruleAppendTargets([draft], subject)[0]);
  };
  api.stats.onConnectionsDetail = listener => {
    test.emitHost = () => listener({reset:true,generation:1,sequence:1,connections:[{
      id:'connection',chains:['node'],rule:'MATCH',metadata:{host:subject.value},upload:100,download:200,
    }]});
    return () => {};
  };
}
const root=createRoot(document.getElementById('root'));
const dialog=(id)=><RuleDialog key={id} instanceId={id} ruleId="r" initialPlane={plane}/>;
test.reopenDialog=()=>flushSync(()=>root.render(dialog('n1-dialog-reopened')));
if (mode==='dialog') useDialogStore.setState({closeInstance:()=>root.render(null)});
if (mode==='mobile') {
  document.documentElement.dataset.mobileOs='android';
  await import('/src/mobile/theme.css');
  await import('/src/mobile/mobile.css');
  const { MobileRulesScreen } = await import('/src/mobile/screens/rules/RulesScreen');
  await import('/src/mobile/redesign.css');
  root.render(<MobileRulesScreen/>);
} else {
  root.render(mode==='dialog'?dialog('n1-dialog'):mode==='home'?<MobileHomeScreen/>:mode==='connections'?<MobileConnectionsScreen/>:<RulesScreen plane={plane}/>);
}
`;
let server: ViteDevServer; let browser: Browser; let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('N1 real component transaction regressions', () => {
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'n1-component-fixture', enforce: 'pre',
      transform(code, id) {
        if(id.endsWith('/mobile/home/MobileHomeScreen.tsx')) return code.replace('  return (\n    <HomeScreenView', '  window.__n1.append = onAppendToRule; window.__n1.chooseSubject = setRuleSubject; window.__n1.subjectValue = ruleSubject;\n  return (\n    <HomeScreenView');
        if(id.endsWith('/mobile/connections/MobileConnectionsScreen.tsx')) return code.replace('  return (\n    <ConnectionsView', '  window.__n1.append = onAppendToRule;\n  return (\n    <ConnectionsView');
      }, resolveId(id) { if (id === '/n1-fixture.tsx') return id; },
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

  for (const mode of ['list', 'mobile']) {
    it(`${mode}: an imported legacy rule stays off until explicitly enabled`, async () => {
      const page = await browser.newPage({ viewport: { width: mode === 'mobile' ? 410 : 1024, height: 820 } });
      try {
        await page.goto(`${origin}/__n1?mode=${mode}`);
        const toggle = page.getByRole('switch', { name: 'Enable / Disable', exact: true });
        await toggle.waitFor();
        await page.evaluate(() => {
          const test = (window as any).__n1;
          test.replaceRule({
            ...test.rule, enabled: false, action: 'block', type: 'processName', values: ['Fixture'],
            combineMode: 'or',
            conditions: [
              { type: 'processName', values: ['Fixture'] },
              { type: 'processPath', values: ['/fixture/bin/example'] },
              { type: 'domain', values: ['a.example'] },
            ],
          });
        });
        await expect.poll(() => toggle.getAttribute('aria-checked')).toBe('false');
        await toggle.click();
        await expect.poll(() => toggle.getAttribute('aria-checked')).toBe('true');
        const [next, plane, previous] = await page.evaluate(() => (window as any).__n1.calls[0]);
        expect(plane).toBe('route');
        expect(previous.enabled).toBe(false);
        expect(previous.effects).toBeUndefined();
        expect(next).toMatchObject({ ...previous, enabled: true, effects: { route: { enabled: true, action: 'block' } } });
      } finally { await page.close(); }
    });
  }

  for (const mode of ['list','dialog','mobile']) for (const plane of ['route','dns']) for (const staged of [false,true]) {
    it(`${mode}/${plane}/${staged}: an intervening edit invalidates delete confirmation`, async () => {
      const page = await browser.newPage();
      try {
        await page.goto(origin+`/__n1?mode=${mode}&plane=${plane}`);
        if (mode === 'mobile') {
          if (plane === 'dns') await page.getByRole('tab', { name: /DNS/ }).click();
          await page.locator('.mr-row-acts button[aria-haspopup="dialog"]').click();
        }
        const button = mode === 'mobile' ? page.locator('.mr-sheet-item.danger')
          : mode === 'list' ? page.locator('button.nd-a.err').first()
          : page.locator('button.btn.ghost').filter({ hasText: /delete/i }).first();
        const confirming = button.and(page.locator('.confirming'));
        await button.waitFor({ timeout: 4000 });
        if (staged) await page.evaluate(()=>(window as any).__n1.staged());
        await button.click({ timeout: 2500 });
        await expect.poll(() => confirming.count(), { message: 'The original rule should arm on the first click' }).toBe(1);
        await page.evaluate(() => {
          const t = (window as any).__n1;
          t.replaceRule(structuredClone(t.rule));
        });
        expect(await confirming.count(), 'An identical replacement should keep the original confirmation').toBe(1);
        await page.evaluate((staged)=>{const t=(window as any).__n1;staged?t.editStaged():t.change();},staged);
        await expect.poll(() => confirming.count(), { message: 'Changing the rule should disarm the first click' }).toBe(0);
        if (mode !== 'dialog' && !staged) {
          expect(await page.getByText('Changed rule', { exact: true }).first().isVisible()).toBe(true);
          await page.evaluate(() => {
            const t = (window as any).__n1;
            t.replaceRule(structuredClone(t.rule));
          });
          expect(await page.getByText('Original rule', { exact: true }).first().isVisible()).toBe(true);
          expect(await confirming.count(), 'Returning to the original rule must leave the confirmation disarmed').toBe(0);
          await page.evaluate(() => (window as any).__n1.change());
        }
        expect(await page.evaluate(() => {
          const t = (window as any).__n1;
          return { calls: t.calls, saves: t.saves };
        })).toEqual({ calls: [], saves: [] });
        if (mode === 'dialog') {
          await button.click({ timeout: 2500 });
          await expect.poll(() => page.evaluate(() => {
            const t = (window as any).__n1;
            return t.notices.includes(t.conflictText);
          }), { message: 'The old form should report a rule conflict' }).toBe(true);
          expect(await confirming.count()).toBe(0);
          await page.evaluate(() => (window as any).__n1.reopenDialog());
        }
        const lateConflict = mode === 'dialog' && plane === 'route' && !staged;
        const draft = mode === 'dialog' && (staged || lateConflict) ? page.locator('dialog[open] #rule-name') : undefined;
        await draft?.fill('Local draft');
        await button.click({ timeout: 2500 });
        await expect.poll(() => confirming.count(), { message: 'The updated rule should require its own first click' }).toBe(1);
        expect(await page.evaluate(() => {
          const t = (window as any).__n1;
          return { calls: t.calls, saves: t.saves };
        })).toEqual({ calls: [], saves: [] });
        if (lateConflict) {
          await page.evaluate(() => {
            const t = (window as any).__n1;
            t.notices.length = 0;
            t.lateConflict = true;
          });
        }
        await button.click({ timeout: 2500 });
        if (staged) {
          await expect.poll(() => page.evaluate(() => {
            const t = (window as any).__n1;
            return t.notices.includes(t.draftBlockedText);
          }), { message: 'The confirmed action should report an overlapping draft' }).toBe(true);
          expect(await page.evaluate(() => {
            const t = (window as any).__n1;
            return { calls: t.calls, saves: t.saves, remarks: t.entries()[0].nextValue.remarks };
          })).toEqual({ calls: [], saves: [], remarks: 'staged change' });
          if (mode === 'mobile') expect(await button.isVisible()).toBe(true);
        } else {
          await expect.poll(() => page.evaluate(() => (window as any).__n1.calls.length)).toBe(1);
          expect(await page.evaluate(() => (window as any).__n1.calls[0])).toMatchObject([
            'r', plane, { id: 'r', remarks: 'Changed rule' },
          ]);
        }
        if (lateConflict) {
          await expect.poll(() => page.evaluate(() => {
            const t = (window as any).__n1;
            return t.notices.includes(t.conflictText);
          }), { message: 'A late structured IPC conflict should use the same conflict notice' }).toBe(true);
        }
        if (draft) {
          expect(await draft.inputValue({ timeout: 1500 })).toBe('Local draft');
          await draft.fill('Edited after conflict');
          expect(await draft.inputValue()).toBe('Edited after conflict');
        }
      } finally {await page.close();}
    });
  }
  for (const mode of ['home','connections']) {
    it(`${mode}: actual append callback sends expected base and refuses a changed staged picker`, async()=>{
      const page=await browser.newPage();
      try {
        await page.goto(origin+'/__n1?mode='+mode);
        await page.waitForFunction(()=>typeof (window as any).__n1.append==='function');
        if(mode==='home'){
          await page.evaluate(()=>{const t=(window as any).__n1;t.chooseSubject(t.subject);});
          await page.waitForFunction(()=>(window as any).__n1.subjectValue !== null);
        }
        await page.evaluate(mode=>{const t=(window as any).__n1;t.race=true;mode==='home'?t.append(t.target):t.append(t.subject,t.target);},mode);
        await page.waitForFunction(()=>(window as any).__n1.calls.length===1);
        expect(await page.evaluate(()=>(window as any).__n1.calls[0][2])).toMatchObject({id:'r',values:['a.example']});
        await page.evaluate(mode=>{const t=(window as any).__n1;t.staged();t.editStaged();if(mode==='home')t.chooseSubject(t.subject);},mode);
        if(mode==='home')await page.waitForFunction(()=>(window as any).__n1.subjectValue !== null);
        await page.evaluate(mode=>{const t=(window as any).__n1;mode==='home'?t.append(t.target):t.append(t.subject,t.target);},mode);
        expect(await page.evaluate(()=>(window as any).__n1.calls.length)).toBe(1);
        expect(await page.evaluate(()=>(window as any).__n1.entries()[0].nextValue.remarks)).toBe('staged change');
      }finally{await page.close();}
    });
  }

  for (const kind of ['single', 'compound']) {
    it(`home TOP/${kind}: a saved occurrence pending removal cannot be appended again before readback`, async () => {
      const page = await browser.newPage();
      try {
        await page.goto(`${origin}/__n1?mode=home&append-removal=${kind}`);
        await page.waitForFunction('typeof window.__n1.emitHost === "function"');
        await page.evaluate('window.__n1.emitHost()');
        const host = page.locator('[data-home-card="host-traffic-top"]').getByRole('button', {name: /b\.example/});
        const dialog = page.getByRole('dialog', {name: 'b.example', exact: true});
        const target = dialog.locator('.h-append-row').filter({hasText: 'Original rule'});
        const add = target.getByRole('button', {name: /Add.*Original rule/});
        const openPicker = async () => {
          await host.click();
          await dialog.getByRole('button', {name: /Add to Existing Rule/}).click();
        };

        await openPicker();
        await target.and(dialog.locator('[data-rule-result="added"]')).waitFor();
        if (kind === 'compound') expect(await target.textContent()).toContain('Disabled');
        await page.evaluate('window.__n1.withDiskRules(false)');
        await target.and(dialog.locator('[data-rule-result]')).waitFor({state: 'hidden'});
        expect(await add.count()).toBe(0);
        await page.evaluate('window.__n1.withDiskRules(true)');

        const pending = target.and(dialog.locator('[data-rule-result="staged"]'));
        await page.evaluate('window.__n1.stageRemoval()');
        await pending.waitFor();
        expect(await add.count()).toBe(0);
        await page.evaluate('window.__n1.withDiskRules(false)');
        await add.waitFor();
        await page.evaluate('window.__n1.attemptAppendWithReadback()');
        expect(await page.evaluate('window.__n1.submitCount')).toBe(0);
        await pending.waitFor();

        await page.evaluate('window.__n1.undoRemoval()');
        await target.and(dialog.locator('[data-rule-result="added"]')).waitFor();
        await page.evaluate('window.__n1.stageRemoval()');
        await pending.waitFor();
        await dialog.getByRole('button', {name: 'Back', exact: true}).click();
        await dialog.getByRole('button', {name: 'Close', exact: true}).click();
        await openPicker();
        await pending.waitFor();
        await page.evaluate('window.__n1.publishRemoval()');
        await add.waitFor();
        expect(await page.evaluate('window.__n1.calls')).toEqual([]);
        expect(await page.evaluate('window.__n1.saves')).toEqual([]);
      } finally { await page.close(); }
    });
  }
});
