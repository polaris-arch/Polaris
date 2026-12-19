import path from 'node:path';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';
import en from '@/i18n/locales/en-US.json';
import ru from '@/i18n/locales/ru.json';
import fa from '@/i18n/locales/fa.json';

const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { MobileConnectionsScreen } from '/src/mobile/connections/MobileConnectionsScreen';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { useMobileFormStore } from '/src/mobile/forms/form-store';
import { MobileShell } from '/src/mobile/MobileShell';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { api } from '/src/ipc/api-client';
import { useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import i18n, { i18nReady, syncLanguageChoice } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/redesign.css';
import '/src/mobile/connections/connections-redesign.css';

const q = new URLSearchParams(location.search);
const theme = q.get('theme');
await i18nReady;
await syncLanguageChoice(q.get('locale'));
document.documentElement.dataset.mobileOs = 'android';
document.documentElement.dataset.theme = theme;
document.documentElement.style.fontSize = q.get('zoom') + '%';
const fixture = window.__ruleCandidateFixture = { writes: 0 };
if (q.has('android-app')) {
  useStagedConfigStore.setState({ enabled: false });
  fixture.openRule = (plane, os = 'android') => {
    document.documentElement.dataset.mobileOs = os;
    useMobileFormStore.getState().open({ kind: 'rule', initialPlane: plane });
  };
  api.system.listInstalledApps = async () => [
    { label: 'Reader', packageName: 'org.Example.reader', system: false },
    { label: 'Maps', packageName: 'org.example.maps', system: false },
  ];
  api.system.listProcesses = async () => {
    throw Error('Android rule editor requested desktop processes');
  };
}
api.proxy.onLifecycle = () => () => {};
api.stats.onConnectionsAggregate = () => () => {};
api.stats.onConnectionsDetail = callback => { fixture.detail = callback; return () => {}; };
api.stats.onConnectionsClosed = () => () => {};
api.stats.subscribe = async () => {};
api.stats.unsubscribe = async () => {};
api.ruleResources.list = async () => q.has('geoip') ? [
 {id:'builtin:geoip-cn',name:'geoip-cn',builtin:true,fileExists:true},
 ...Array.from({length:30},(_,i)=>({id:'builtin:geoip-test'+i,name:'geoip-test'+i,builtin:true,fileExists:true})),
] : [
 {id:'builtin:geosite-cn',name:'Built-in fixture',builtin:true,fileExists:true},
 {id:'external-demo',name:'External fixture',builtin:false,fileExists:true},
];
api.rules.add = api.rules.update = api.rules.delete = async () => {
 fixture.writes++; throw Error('Unexpected rule write in choice paint test');
};
if (q.has('android-app')) api.rules.add = async (rule, plane) => {
  fixture.writes++;
  fixture.saved = { rule, plane };
  return { ...rule, id: 'saved-android-app' };
};
const host = 'connection-fixture.test';
const rule = {id:'test-rule',remarks:'Condition choices fixture',enabled:true,action:'direct',
 type:q.has('geoip')?'geoip':'ruleSet',values:[],combineMode:'or',
 conditions:[{type:q.has('geoip')?'geoip':'ruleSet',values:[]},{type:'domain',values:[host]}]};
useAppStore.setState({ config:{servers:[],subscriptions:[],dnsRules:[],trafficRules:[rule]}, privacyMode:false });
fixture.publish = () => {
 const at = Date.now();
 fixture.detail({reset:true,generation:1,sequence:1,at,connections:[{
  id:'connection-fixture', chains:['direct'],rule:'direct',metadata:{host},
 }]});
};
createRoot(document.getElementById('root')).render(<>
 <MobileShell active="connections" onSelect={() => {}} uiTheme={theme} toastHost={<MobileToaster />}>
  <MobileConnectionsScreen />
 </MobileShell>
 <MobileFormHost />
</>);
`;
let browser: Browser;
let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile shared rule condition choices', () => {
  setupViteBrowser('polaris-rule-candidate-vite-', root, {
    name: 'rule-candidate-fixture',
    resolveId(id) { if (id === '/rule-candidate-fixture.tsx') return id; },
    load(id) { if (id === '/rule-candidate-fixture.tsx') return entry; },
    configureServer(vite) {
      vite.middlewares.use('/__rule-candidates', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__rule-candidates',
          '<html><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/rule-candidate-fixture.tsx"></script></html>'));
      });
    },
  }, (readyBrowser, readyOrigin) => { browser = readyBrowser; origin = readyOrigin; });

  it('selects matching installed applications only in Android traffic rules', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 820 }, hasTouch: true });
    page.setDefaultTimeout(7_000);
    try {
      await page.goto(origin + '/__rule-candidates?theme=light&locale=en-US&zoom=100&android-app');
      await page.waitForFunction('typeof window.__ruleCandidateFixture?.openRule === "function"');
      for (const [plane, os] of [['dns', 'android'], ['route', 'ios']] as const) {
        await page.evaluate(([plane, os]) => (window as any).__ruleCandidateFixture.openRule(plane, os), [plane, os]);
        const form = page.getByRole('dialog', { name: en.rules.newTitle, exact: true });
        await form.getByRole('button', { name: en.rules.matchType, exact: true }).click();
        const picker = page.getByRole('dialog', { name: en.rules.matchType, exact: true });
        await picker.waitFor();
        expect(await picker.getByText(en.mobileRules.seg.apps, { exact: true }).count()).toBe(0);
        await picker.getByRole('button', { name: en.common.close, exact: true }).click();
        await picker.waitFor({ state: 'hidden' });
        await form.locator('.m-form-x').click();
        await form.waitFor({ state: 'hidden' });
      }

      await page.evaluate(() => (window as any).__ruleCandidateFixture.openRule('route'));
      const form = page.getByRole('dialog', { name: en.rules.newTitle, exact: true });
      await form.locator('#mrf-name').fill('Installed app fixture');
      await form.getByRole('button', { name: en.rules.matchType, exact: true }).click();
      const picker = page.getByRole('dialog', { name: en.rules.matchType, exact: true });
      await picker.getByRole('option', { name: en.mobileRules.seg.apps, exact: true }).click();
      const list = form.getByRole('listbox', { name: en.mobileRules.seg.apps });
      await list.getByRole('option', { name: /Reader/ }).waitFor();
      expect(await form.getByText(en.mobileRules.appVpnOnly, { exact: true }).count()).toBe(1);
      expect(await form.locator('textarea').count()).toBe(0);
      const save = form.getByRole('button', { name: en.common.save, exact: true });
      await save.click();
      await page.getByText(en.mobileRules.appConditionRequired, { exact: true }).waitFor();
      expect(await page.evaluate('window.__ruleCandidateFixture.writes')).toBe(0);
      await form.getByRole('button', { name: en.common.search, exact: true }).click();
      const search = form.getByRole('searchbox');
      await search.fill('org.example.reader');
      expect(await list.getByRole('option').count()).toBe(1);
      await list.getByRole('option', { name: /Reader/ }).click();
      await search.press('Escape');
      await list.getByRole('option', { name: /Maps/ }).click();
      await save.click();
      await page.waitForFunction('window.__ruleCandidateFixture.writes === 1');
      expect(await page.evaluate('window.__ruleCandidateFixture.saved')).toMatchObject({
        plane: 'route',
        rule: { type: 'processPath', values: ['org.Example.reader', 'org.example.maps'] },
      });
    } finally { await page.close(); }
  }, 25_000);

  it.each([
    { theme: 'light', locale: 'en-US', messages: en, width: 390, height: 820, zoom: 100 },
    { theme: 'dark', locale: 'en-US', messages: en, width: 844, height: 390, zoom: 100 },
    { theme: 'light', locale: 'ru', messages: ru, width: 320, height: 760, zoom: 150 },
    { theme: 'dark', locale: 'fa', messages: fa, width: 320, height: 760, zoom: 150 },
  ])('paints and operates both groups, live count, and candidate frame ($theme $locale $width)', async ({ theme, locale, messages, width, height, zoom }) => {
    const page = await browser.newPage({ viewport:{width,height}, hasTouch: true });
    page.setDefaultTimeout(7_000);
    try {
      await page.goto(origin + `/__rule-candidates?theme=${theme}&locale=${locale}&zoom=${zoom}`);
      await page.getByRole('tab', { name: messages.connections.activeTab, exact: true }).click();
      await page.waitForFunction(() => typeof (window as any).__ruleCandidateFixture?.detail === 'function');
      await page.evaluate(() => (window as any).__ruleCandidateFixture.publish());
      await page.getByRole('button', { name: messages.mobileConnections.rowMore, exact: true }).tap();
      const actions = page.getByRole('dialog', { name: messages.mobileConnections.actions, exact: true });
      await actions.getByRole('button', { name: messages.rules.removeFromRule, exact: true }).click();
      const candidate = actions.locator('[data-conn-remove-row="remove:test-rule"]');
      await candidate.getByRole('button', { name: messages.rules.editTitle + ' Condition choices fixture', exact: true }).click();
      const form = page.getByRole('dialog', { name: messages.rules.editTitle, exact: true });
      const logic = form.getByRole('group', { name: messages.rules.combineMode, exact: true });
      const category = form.getByRole('group', { name: messages.rules.candidateGroup, exact: true });
      const count = form.locator('.m-rule-only-selected');
      const list = form.locator('.m-rule-candidate-list');
      const options = list.getByRole('option');
      const selectedText = (value: number) => messages.rules.candidateSelected.replace('{{n}}', String(value));
      await category.waitFor();
      expect(await form.getByRole('heading', {name:messages.rules.conditions,exact:true}).count()).toBe(1);
      const manual = form.locator('.mr-fold').filter({hasText:messages.rules.manualInput});
      const summary = manual.locator('summary');
      expect(await manual.evaluate(el => {
        const frame = el.parentElement!.querySelector('.m-rule-candidate-frame')!.getBoundingClientRect();
        return el.getBoundingClientRect().top - frame.bottom;
      })).toBeGreaterThanOrEqual(8);
      expect(await summary.locator('svg').count()).toBe(1);
      expect(await summary.locator('.mr-cnt').count()).toBe(0);
      expect(await summary.evaluate(el => getComputedStyle(el).backgroundColor)).toBe('rgba(0, 0, 0, 0)');
      await summary.click();
      expect(await manual.locator('textarea').isVisible()).toBe(true);
      await summary.click();
      expect(await manual.locator('textarea').isVisible()).toBe(false);
      const search = form.getByRole('searchbox');
      const searchToggle = form.getByRole('button', { name:messages.common.search, exact:true });
      expect(await search.count()).toBe(0);
      await searchToggle.click();
      expect(await search.evaluate(el => el === document.activeElement)).toBe(true);
      const searchLayout = await form.locator('.m-rule-candidate-frame').evaluate(frame => {
        const tabs = frame.querySelector('[data-choice-appearance]')!.getBoundingClientRect();
        const tag = frame.querySelector('.m-rule-only-selected')!.getBoundingClientRect();
        const field = frame.querySelector('.m-toolbar-search-field')!.getBoundingClientRect();
        const bounds = frame.getBoundingClientRect();
        const em = parseFloat(getComputedStyle(document.documentElement).fontSize);
        return { wraps: field.top >= tag.bottom, tabsAndTag: Math.min(tabs.bottom, tag.bottom) > Math.max(tabs.top, tag.top),
          inset: field.left >= bounds.left && field.right <= bounds.right,
          narrow: frame.clientWidth - parseFloat(getComputedStyle(frame).paddingInlineStart) * 2 < 26 * em };
      });
      expect(searchLayout).toMatchObject({ tabsAndTag: true, inset: true, wraps: searchLayout.narrow });
      await search.fill('External fixture');
      expect(await options.count()).toBe(1);
      await search.press('Escape');
      expect(await search.count()).toBe(0);
      expect(await searchToggle.evaluate(el => el === document.activeElement)).toBe(true);
      expect(await options.count()).toBe(2);
      expect(await logic.getByRole('button').count()).toBe(2);
      expect(await category.getByRole('button').count()).toBe(3);
      expect(await options.count()).toBe(2);
      expect(await count.textContent()).toBe(selectedText(0));
      const styles = await form.evaluate(el => {
        const bounds = (el: Element) => el.getBoundingClientRect().toJSON();
        const selected = [...el.querySelectorAll('[data-choice-appearance="ink"]')].map(group => {
          const chosen = group.querySelector('[aria-pressed="true"]')!;
          const css = getComputedStyle(chosen), ink = getComputedStyle(chosen, '::after');
          const face = getComputedStyle(group);
          const reference = el.ownerDocument.createElement('div');
          reference.style.backgroundColor = 'var(--material-card)';
          el.append(reference);
          const cardRef = getComputedStyle(reference).backgroundColor;
          reference.remove();
          return { border: face.borderTopWidth, face: face.backgroundColor, cardRef, candidate: group.parentElement?.classList.contains('m-rule-candidate-toolbar'), fill: css.backgroundColor,
            shadow: css.boxShadow, color: css.color, ink: ink.backgroundColor, inkHeight: ink.height,
            overflow: group.scrollWidth > group.clientWidth + 1, targets: [...group.querySelectorAll('button')].map(button => bounds(button).height) };
        });
        const listbox = el.querySelector('.m-rule-candidate-list')!;
        const frame = getComputedStyle(listbox.closest('.m-rule-candidate-frame')!);
        const counter = el.querySelector('.m-rule-only-selected')!;
        const toolbar = el.querySelector('.m-rule-candidate-toolbar')!;
        const cs = getComputedStyle(counter);
        const countRect = bounds(counter), strip = bounds(toolbar);
        return { selected, frame: { border:frame.borderTopWidth, radius:frame.borderTopLeftRadius, color:frame.borderTopColor,
          pad:getComputedStyle(listbox).paddingInlineStart, overflow:listbox.scrollWidth>listbox.clientWidth+1, y:frame.overflowY, listBorder:getComputedStyle(listbox).borderTopWidth },
          footer:el.querySelector('.m-form-foot')?.getBoundingClientRect().height,
          count:{border:cs.borderTopWidth,background:cs.backgroundColor,shadow:cs.boxShadow, height:countRect.height,
            endGap:(cs.direction==='rtl'?countRect.left-strip.left:strip.right-countRect.right)-parseFloat(getComputedStyle(toolbar).paddingInlineEnd), dir:cs.direction} };
      });
      for (const group of styles.selected) {
        expect(group).toMatchObject({ border:group.candidate?'0px':'1px', face:group.candidate?'rgba(0, 0, 0, 0)':group.cardRef, fill:'rgba(0, 0, 0, 0)', shadow:'none', ink:group.color, overflow:false });
        expect(parseFloat(group.inkHeight)).toBeGreaterThan(0);
        expect(group.targets.every(height => height >= 44)).toBe(true);
      }
      expect(styles.frame).toMatchObject({ border:'1px', overflow:false, y:'visible', listBorder:'0px' });
      expect(styles.frame.color).not.toBe('rgba(0, 0, 0, 0)');
      expect(parseFloat(styles.frame.radius)).toBeGreaterThan(0);
      expect(parseFloat(styles.frame.pad)).toBeGreaterThan(0);
      expect(styles.footer).toBeGreaterThan(0);
      expect(styles.count).toMatchObject({ border:'0px', background:'rgba(0, 0, 0, 0)', shadow:'none', dir:locale==='fa'?'rtl':'ltr' });
      expect(styles.count.height).toBeGreaterThanOrEqual(44);
      expect(Math.abs(styles.count.endGap)).toBeLessThan(1);
      await logic.getByRole('button', {name:messages.rules.combineAnd,exact:true}).click();
      expect(await logic.getByRole('button',{ name:messages.rules.combineAnd,exact:true }).getAttribute('aria-pressed')).toBe('true');
      await count.press('Space');
      expect(await count.getAttribute('aria-pressed')).toBe('true');
      expect(await options.count()).toBe(0);
      expect(await list.textContent()).toBe(messages.common.noResults);
      expect(await count.textContent()).toBe(selectedText(0));
      expect(await count.evaluate(el=>getComputedStyle(el).outlineWidth)).toBe('2px');
      await count.press('Space');
      await category.getByRole('button',{ name:messages.resCatalog.builtin,exact:true }).click();
      expect(await options.count()).toBe(1);
      const builtin = options.filter({ hasText:'Built-in fixture' });
      await builtin.click();
      expect(await builtin.getAttribute('aria-selected')).toBe('true');
      expect(await builtin.evaluate(el => {
        const swatch = el.ownerDocument.createElement('span');
        swatch.style.color = 'hsl(var(--flow-hi))';
        el.append(swatch);
        const paint = el.querySelector('.m-rule-candidate-pill')!;
        const matches = getComputedStyle(paint).color === getComputedStyle(swatch).color;
        swatch.remove();
        return matches && paint.getBoundingClientRect().height < el.getBoundingClientRect().height;
      })).toBe(true);
      expect(await count.textContent()).toBe(selectedText(1));
      expect(await count.evaluate(el=>getComputedStyle(el).borderTopWidth)).toBe('0px');
      await category.getByRole('button',{ name:messages.resCatalog.external,exact:true }).click();
      expect(await options.count()).toBe(1);
      expect(await options.first().innerText()).toContain('External fixture');
      await count.click();
      expect(await options.count()).toBe(0);
      await category.getByRole('button',{name:messages.common.all,exact:true}).click();
      expect(await options.count()).toBe(1);
      await builtin.click();
      expect(await options.count()).toBe(0);
      expect(await count.textContent()).toBe(selectedText(0));
      await count.click();
      expect(await options.count()).toBe(2);
      expect(await page.evaluate(() => (window as any).__ruleCandidateFixture.writes)).toBe(0);
      console.log(JSON.stringify({theme,locale,width,logicAnd:true,countTrace:[0,1,0],styles}));
    } finally { await page.close(); }
  }, 25_000);
  it('keeps all GeoIP origins selectable and shows an empty category', async () => {
    const page = await browser.newPage({viewport:{width:390,height:820}});
    page.setDefaultTimeout(4_000);
    try {
      await page.goto(origin+'/__rule-candidates?theme=light&locale=en-US&zoom=100&geoip');
      await page.getByRole('tab',{name:en.connections.activeTab,exact:true}).click();
      await page.waitForFunction(() => typeof (window as any).__ruleCandidateFixture?.detail === 'function');
      await page.evaluate(() => (window as any).__ruleCandidateFixture.publish());
      await page.getByRole('button',{name:en.mobileConnections.rowMore,exact:true}).click();
      const actions = page.getByRole('dialog',{name:en.mobileConnections.actions,exact:true});
      await actions.getByRole('button',{name:en.rules.removeFromRule,exact:true}).click();
      await actions.locator('[data-conn-remove-row="remove:test-rule"]').getByRole('button',{
        name:en.rules.editTitle+' Condition choices fixture',exact:true,
      }).click();
      const form = page.getByRole('dialog',{name:en.rules.editTitle,exact:true});
      const category = form.getByRole('group',{name:en.rules.candidateGroup,exact:true});
      const listbox = form.getByRole('listbox',{name:en.rules.types.geoip.name});
      expect(await category.getByRole('button').count()).toBe(3);
      await expect.poll(() => listbox.getByRole('option').count()).toBe(31);
      expect(await listbox.evaluate(el => {
        const [first, second] = Array.from(el.querySelectorAll('.m-rule-candidate-chip')).map(chip => chip.getBoundingClientRect());
        const paint = el.querySelector('.m-rule-candidate-pill')!.getBoundingClientRect();
        return first && second && first.height >= 44 && first.top === second.top && first.right < second.left &&
          paint.height <= 30 && paint.width > paint.height;
      })).toBe(true);
      const inventory = form.locator('.m-rule-candidate-frame');
      const before = (await inventory.boundingBox())!;
      expect(await listbox.evaluate(el => {
        const bar = el.previousElementSibling!.getBoundingClientRect();
        const last = el.lastElementChild!;
        el.scrollTop = el.scrollHeight;
        return getComputedStyle(el).overflowY === 'auto' && el.scrollTop > 0 &&
          el.previousElementSibling!.getBoundingClientRect().top === bar.top &&
          last.getBoundingClientRect().bottom <= el.getBoundingClientRect().bottom + 1;
      })).toBe(true);
      expect(await form.locator('.m-rule-candidate-toolbar').evaluate(el => getComputedStyle(el).borderBottomWidth)).toBe('1px');
      await category.getByRole('button',{name:en.resCatalog.external,exact:true}).click();
      expect(await listbox.getByRole('option').count()).toBe(0);
      expect(await listbox.textContent()).toBe(en.common.noResults);
      expect((await inventory.boundingBox())!.height).toBe(before.height);
      await category.getByRole('button',{name:en.resCatalog.builtin,exact:true}).click();
      expect(await listbox.getByRole('option').count()).toBe(31);
      await category.getByRole('button',{name:en.common.all,exact:true}).click();
      expect(await listbox.getByRole('option').count()).toBe(31);
      expect(await page.evaluate(() => (window as any).__ruleCandidateFixture.writes)).toBe(0);
    } finally { await page.close(); }
  }, 15_000);
});
