/** Real Chromium/CSS fixtures exercise the native-data consumer; these are not iPhone Duo runtime claims. */
import { beforeAll, afterAll, describe, expect, it } from 'vitest';
import { chromium, type Browser, type Locator, type Page } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { stripTypeScriptTypes } from 'node:module';
import { fileURLToPath } from 'node:url';
import { cssChain, resolveChromeBinary } from '@/styles/css-oracle.test-support';
import * as ts from '@/test/ts-compiler';
import type { ReservedRegion } from './ios-layout';

let browser: Browser, css: string;
const measurements: unknown[] = [];
let cssInputs: unknown[] = [];
const sha256 = (text: string): string => createHash('sha256').update(text).digest('hex');
const runtime = stripTypeScriptTypes(readFileSync(new URL('./ios-layout.ts', import.meta.url), 'utf8'));
const innerPortrait = stripTypeScriptTypes(readFileSync(new URL('./ios-inner-portrait.ts', import.meta.url), 'utf8'));
// Execute the real entry's native layout block, including its keyboard/focus
// scheduling. Only the Tauri platform providers are fixture bindings.
const entryPath = fileURLToPath(new URL('./MobileMain.tsx', import.meta.url));
const entrySource = readFileSync(entryPath, 'utf8');
const entryBlocks = ts.parseSourceFile(entryPath, entrySource).statements.filter((node) =>
  ts.isIfStatement(node) && entrySource.slice(node.expression.pos, node.expression.end).trim() === "isTauri() && platform() === 'ios'");
if (entryBlocks.length !== 1) throw new Error('Expected exactly one production iOS layout initializer');
const entry = stripTypeScriptTypes(entrySource.slice(entryBlocks[0].pos, entryBlocks[0].end));
beforeAll(async () => {
  const chain = await cssChain('mobile');
  css = chain.map((unit) => unit.css).join('\n');
  cssInputs = chain.map((unit) => ({ file: unit.file, compiledSha256: sha256(unit.css) }));
  browser = await chromium.launch({ chromiumSandbox: true, executablePath: resolveChromeBinary(), headless: true });
});
afterAll(async () => {
  await browser?.close();
  if (process.env.POLARIS_IOS_LAYOUT_EVIDENCE) writeFileSync(process.env.POLARIS_IOS_LAYOUT_EVIDENCE,
    JSON.stringify({ scope: 'Chromium fixtures: synthetic markup/native regions/visual viewport, actual production JS blocks and CSS chain; not Duo/WKWebView acceptance',
      browser: browser.version(), moduleSha256: sha256(runtime), entryBlockSha256: sha256(entry), cssInputs, measurements }, null, 2) + '\n');
});

const shell = `<div id="root"><div class="m-shell" data-navigation="visible">
  <div class="m-screen-viewport"><div class="m-scroll"><div class="m-page"><section><div style="height:180px"></div>
    <div class="h-nodetop"><button class="h-nodelead"><span class="h-nodemeta"><span class="h-runchip">Stopped</span></span></button><button class="h-connect-action" data-write-control="connect" aria-label="Connect">⏻</button></div>
    <div style="height:1800px">Continuous list content</div></section></div></div></div>
  <div class="m-dock"><div class="m-toast-host"><div class="m-toast">Feedback</div></div>
    <div class="m-pending-slot"><div class="m-pending"><span class="m-pending-text">Pending choice</span><button class="m-pending-btn">Apply</button></div></div>
    <nav class="m-nav"><div class="m-nav-tabs">${['Home','Nodes','Rules','Connections','Settings'].map((name) => `<button class="m-nav-item" aria-label="${name}"><svg class="m-nav-icon" aria-hidden="true"></svg></button>`).join('')}</div></nav>
  </div></div></div>`;
const form = `<div class="m-form-layer"><button class="m-form-scrim"></button><section class="m-form-panel">
  <div class="m-form-grip"></div><div class="m-sheet-heading m-form-head"><h2 class="m-sheet-title m-form-title">Edit draft</h2><button class="m-sheet-close m-form-x">Close</button></div>
  <div class="m-form-body"><input id="draft" class="m-form-input" value="original"><div style="height:140px">Fields</div></div>
  <footer class="m-form-foot"><button class="m-form-btn">Cancel</button><button class="m-form-btn primary">Save</button></footer></section></div>`;

async function fixture(options: { side?: string; dir?: string; platform?: string; withForm?: boolean } = {}): Promise<Page> {
  const page = await browser.newPage({ viewport: { width: 800, height: 800 } });
  const origin = 'https://ios-layout.fixture';
  const scripts: Record<string, string> = {
    '/ios-layout': runtime,
    '/ios-inner-portrait': innerPortrait,
    '/entry.js': `import { installAndroidFoldLayout, installIosLayout, refreshNativeViewportCss, revealFocusedFormField } from './ios-layout';
      import.meta.hot = { dispose: (callback) => { window.__disposeLayout = callback; } };
      const isTauri = () => true; const platform = () => ${JSON.stringify(options.platform ?? 'ios')};
      ${entry}
      if (platform() === 'android') import.meta.hot.dispose(installAndroidFoldLayout());`,
  };
  // Serve the unmodified module imports on a browser origin without a network request.
  await page.route(`${origin}/**`, (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/') return route.fulfill({ contentType: 'text/html', body: '<!doctype html><html></html>' });
    const script = scripts[path];
    if (script !== undefined) return route.fulfill({ contentType: 'text/javascript', body: script });
    return route.abort();
  });
  await page.goto(origin);
  await page.setContent(`<html dir="${options.dir ?? 'ltr'}" data-mobile-os="${options.platform ?? 'ios'}" data-ios-layout-source="uikit-viewport" data-ios-vertical-bar-side="${options.side ?? 'unspecified'}" data-ios-horizontal-size-class="compact" data-ios-vertical-size-class="regular"><head><style>${css}</style></head><body>${shell}${options.withForm ? form : ''}</body></html>`);
  await page.evaluate(() => {
    for (const edge of ['t','r','b','l']) document.documentElement.style.setProperty(`--safe-${edge}`, '0px');
    (window as unknown as { __polarisIosViewport: unknown }).__polarisIosViewport = { sequence: 1, value: { width: 800, height: 800, verticalBarSide: 'unspecified', reservedRegions: [] } };
  });
  await page.addScriptTag({ type: 'module', url: `${origin}/entry.js` });
  expect(await page.evaluate(() => typeof (window as unknown as { __disposeLayout?: unknown }).__disposeLayout)).toBe('function');
  await settle(page);
  return page;
}

async function settle(page: Page): Promise<void> {
  await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(() => resolve())))));
}

async function regions(page: Page, value: ReservedRegion[]): Promise<void> {
  await page.evaluate((reservedRegions) => {
    const snapshot = (window as unknown as { __polarisIosViewport: { sequence: number; value: { reservedRegions: unknown[] } } }).__polarisIosViewport;
    snapshot.value.reservedRegions = reservedRegions;
    snapshot.sequence += 1;
    window.dispatchEvent(new Event('polaris-ios-viewport-change'));
  }, value);
  await settle(page);
}

async function overlaps(page: Page, selector: string, value: ReservedRegion[]): Promise<boolean> {
  return page.locator(selector).evaluate((el, items) => {
    const a = el.getBoundingClientRect();
    return items.some((r) => (r.width === 0 ? a.left < r.x && a.right > r.x : a.left < r.x + r.width && a.right > r.x) &&
      (r.height === 0 ? a.top < r.y && a.bottom > r.y : a.top < r.y + r.height && a.bottom > r.y));
  }, value);
}

async function observe(page: Page, name: string, selectors: string[], extra: Record<string, unknown> = {}): Promise<void> {
  measurements.push({ name, ...extra, ...await page.evaluate((items) => ({
    native: window.__polarisIosViewport,
    viewport: window.visualViewport && { x: window.visualViewport.offsetLeft, y: window.visualViewport.offsetTop,
      width: window.visualViewport.width, height: window.visualViewport.height, scale: window.visualViewport.scale },
    focus: { id: document.activeElement?.id, value: document.activeElement instanceof HTMLInputElement ? document.activeElement.value : null },
    elements: items.map((selector) => {
      const el = document.querySelector<HTMLElement>(selector);
      if (!el) throw new Error(`No observed fixture element: ${selector}`);
      return { selector, rect: el.getBoundingClientRect().toJSON(), scrollTop: el.scrollTop,
        overflowY: getComputedStyle(el).overflowY, offsetParent: el.offsetParent?.className ?? null, dataset: { ...el.dataset } };
    }),
  }), selectors) });
}

async function selectedBackground(tab: Locator) {
  return tab.evaluate(el => {
    const item = el.getBoundingClientRect();
    const nav = el.closest('.m-nav')!.getBoundingClientRect();
    const marker = getComputedStyle(el, '::before');
    return {
      bottomGap: nav.bottom - item.bottom + parseFloat(marker.bottom),
      outsideHit: document.elementFromPoint(item.x + item.width / 2, item.bottom + 1)?.closest('button') === el,
    };
  });
}

describe('local UIKit reserved-region consumption', () => {
  it.each(['light', 'dark'] as const)('paints the phone sheet through the %s gesture inset without moving its controls', async (theme) => {
    const page = await fixture({ withForm: true });
    try {
      await page.setViewportSize({ width: 440, height: 956 });
      await page.evaluate((value) => {
        const root = document.documentElement;
        root.dataset.theme = value;
        root.style.setProperty('--safe-b', '34px');
        const viewport = window.__polarisIosViewport!;
        Object.assign(viewport.value, { width: 440, height: 956, bottom: 34, keyboardVisibleBottom: 956 });
        viewport.sequence += 1;
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      }, theme);
      await settle(page);
      for (const compact of [false, true]) {
        await page.locator('.m-form-layer').evaluate((el, value) => el.toggleAttribute('data-compact', value), compact);
        const panel = (await page.locator('.m-form-panel').boundingBox())!;
        const button = (await page.locator('.m-form-btn.primary').boundingBox())!;
        expect(panel.y + panel.height).toBeCloseTo(956, 0);
        expect(button.y + button.height).toBeLessThanOrEqual(922);

        const strip = await page.screenshot({ clip: { x: 3, y: 920, width: 1, height: 36 } });
        const pixels = await page.evaluate(async (image) => {
          const blob = await (await fetch('data:image/png;base64,' + image)).blob();
          const bitmap = await createImageBitmap(blob);
          const canvas = document.createElement('canvas');
          canvas.width = bitmap.width;
          canvas.height = bitmap.height;
          const context = canvas.getContext('2d')!;
          context.drawImage(bitmap, 0, 0);
          const material = Array.from(context.getImageData(0, 0, 1, 1).data);
          const bottom = Array.from(context.getImageData(0, bitmap.height - 1, 1, 1).data);
          bitmap.close();
          return { material, bottom };
        }, strip.toString('base64'));
        expect(pixels.bottom).toEqual(pixels.material);
      }
    } finally { await page.close(); }
  });

  it.each([
    [390, 844, 'ltr', 'light'],
    [390, 844, 'rtl', 'dark'],
    [844, 390, 'ltr', 'dark'],
    [844, 390, 'rtl', 'light'],
  ] as const)('docks Android dialogs and option sheets at %d × %d (%s %s)', async (width, height, dir, theme) => {
    const page = await fixture({ platform: 'android', dir });
    try {
      await page.setViewportSize({ width, height });
      await page.evaluate(({ theme, width, height, form }) => {
        const root = document.documentElement;
        root.dataset.theme = theme;
        root.style.setProperty('--safe-l', width > height ? '48px' : '0px');
        root.style.setProperty('--safe-r', '0px');
        root.style.setProperty('--safe-b', '24px');
        document.body.insertAdjacentHTML('beforeend', form);
        const layer = document.querySelector('.m-form-layer')!;
        layer.setAttribute('data-compact', '');
        layer.setAttribute('role', 'dialog');
        layer.setAttribute('aria-modal', 'true');
      }, { theme, width, height, form });
      const nav = page.locator('.m-nav');
      expect(await nav.isVisible()).toBe(false);
      const panel = (await page.locator('.m-form-panel').boundingBox())!;
      expect(panel.y + panel.height).toBeCloseTo(height, 0);
      const footerBottom = await page.locator('.m-form-btn.primary').evaluate(el => el.getBoundingClientRect().bottom);
      expect(footerBottom).toBeLessThanOrEqual(height - 24);
      await page.locator('.m-form-layer').evaluate(el => el.remove());
      expect(await nav.isVisible()).toBe(true);

      // In-screen node menus also consume the area released by the hidden dock.
      await page.locator('.m-page').evaluate(el => el.insertAdjacentHTML('beforeend',
        '<div class="mn-sheet-layer" role="dialog" aria-modal="true"><div class="mn-sheet"><button>Choose</button></div></div>'));
      const node = (await page.locator('.mn-sheet').boundingBox())!;
      expect(node.y + node.height).toBeCloseTo(height, 0);
      expect(Math.abs(node.x - (width - node.width) / 2)).toBeLessThan(2);
      await page.locator('.mn-sheet-layer').evaluate(el => el.remove());

      await page.locator('body').evaluate(el => el.insertAdjacentHTML('beforeend',
        `<div class="m-select-layer"><div class="m-select-panel" role="dialog" aria-modal="true"><div role="listbox">
          <button role="option" aria-selected="true"><span>نام بسیار طولانی AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA</span><span aria-hidden="true">✓</span></button></div></div></div>`));
      const layout = await page.locator('.m-select-panel').evaluate(panel => {
        const style = getComputedStyle(panel);
        const list = panel.querySelector('[role="listbox"]')!;
        const row = list.querySelector('[role="option"]')!;
        const box = panel.getBoundingClientRect();
        return { bottom: box.bottom, x: box.x, width: box.width, leftPadding: style.paddingLeft, rightPadding: style.paddingRight,
          rowWidth: row.getBoundingClientRect().width, listWidth: list.getBoundingClientRect().width,
          textAlign: getComputedStyle(row).textAlign, overflows: row.scrollWidth > row.clientWidth };
      });
      expect(layout.bottom).toBeCloseTo(height, 0);
      expect(layout.x).toBeCloseTo((width - layout.width) / 2, 0);
      expect(layout.leftPadding).toBe(layout.rightPadding);
      expect(layout.rowWidth).toBeCloseTo(layout.listWidth, 0);
      expect(layout.textAlign).toBe('start');
      expect(layout.overflows).toBe(false);
    } finally { await page.close(); }
  });

  it.each([['ios', 34], ['android', 24]] as const)('%s keeps every compact tab above the system inset', async (platform, inset) => {
    const page = await fixture({ platform });
    try {
      await page.setViewportSize({ width: 440, height: 956 });
      await page.evaluate(({ platform, inset }) => {
        document.querySelector('.m-pending-slot')!.replaceChildren();
        document.querySelector('.m-nav-item:last-child')!.setAttribute('aria-current', 'page');
        document.documentElement.style.setProperty('--safe-b', `${inset}px`);
        if (platform === 'ios') Object.assign(window.__polarisIosViewport!.value, {
          width: 440, height: 956, bottom: inset, keyboardVisibleBottom: 956,
        });
      }, { platform, inset });
      const camera: ReservedRegion = { kind: 'occlusion', x: 150, y: 0, width: 140, height: 62 };
      if (platform === 'ios') await regions(page, [camera]);
      else await settle(page);

      const nav = page.locator('.m-nav');
      const checkTabs = async (height: number, bottom: number) => {
        const tabs = await nav.locator('.m-nav-item').evaluateAll(items => items.map(tab => {
          const rect = tab.getBoundingClientRect();
          const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.bottom - 1)?.closest('button') === tab;
          return { width: rect.width, height: rect.height, bottom: rect.bottom, hit };
        }));
        expect(tabs).toHaveLength(5);
        for (const tab of tabs) {
          expect(tab.width).toBeGreaterThanOrEqual(48);
          expect(tab).toMatchObject({ height, bottom, hit: true });
        }
      };
      const capsuleGap = platform === 'android' ? 4 : 0;
      const capsulePadding = platform === 'android' ? 4 : 0;
      const capsuleBorder = platform === 'android' ? 1 : 0;
      const capsuleInset = capsulePadding + capsuleBorder;
      await checkTabs(48, 956 - inset - capsuleGap - capsuleInset);
      const surface = await nav.boundingBox();
      expect(surface).toMatchObject({ x: 16, width: 408, height: platform === 'ios' ? 61 : 48 + 2 * capsuleInset });
      expect(surface!.y + surface!.height).toBe(platform === 'ios' ? 934 : 932 - capsuleGap);
      // Android's underline paints across the capsule padding up to its border.
      expect(await selectedBackground(nav.locator('[aria-current="page"]'))).toEqual({
        bottomGap: platform === 'android' ? capsuleBorder : 2, outsideHit: false,
      });
      expect(await page.evaluate(() => document.elementFromPoint(innerWidth / 2, innerHeight - 2)?.className))
        .toBe(platform === 'ios' ? 'm-shell' : 'm-dock');

      if (platform === 'android') {
        const dockTop = await page.locator('.m-dock').evaluate(el =>
          el.getBoundingClientRect().top + parseFloat(getComputedStyle(el).borderTopWidth));
        expect(surface!.y - dockTop).toBe(capsuleGap);
        const contentOffset = await nav.locator('[aria-current="page"]').evaluate(tab => {
          const item = tab.getBoundingClientRect();
          const icon = tab.querySelector('.m-nav-icon')!.getBoundingClientRect();
          return (icon.top - item.top) - (item.bottom - icon.bottom);
        });
        expect(contentOffset).toBeCloseTo(0, 1);
        const root = page.locator('html');
        await root.evaluate(el => {
          el.style.setProperty('--m-vv-height', '600px');
          el.style.setProperty('--m-vv-occluded-bottom', '356px');
        });
        expect((await nav.boundingBox())!.height).toBe(64);
        await checkTabs(64 - 2 * capsuleBorder, 600 - inset - capsuleBorder);
        await root.evaluate(el => {
          el.style.removeProperty('--m-vv-height');
          el.style.removeProperty('--m-vv-occluded-bottom');
          el.style.setProperty('--safe-b', '0px');
        });
        expect((await nav.boundingBox())!.height).toBe(64);
        await checkTabs(64 - 2 * capsuleBorder, 956 - capsuleBorder);
      } else {
        await page.evaluate(() => Object.defineProperty(window.visualViewport!, 'height', { configurable: true, value: 922 }));
        await regions(page, [camera]);
        await checkTabs(48, 922);
        await page.evaluate(() => {
          Reflect.deleteProperty(window.visualViewport!, 'height');
          window.__polarisIosViewport!.value.keyboardVisibleBottom = 922;
        });
        await regions(page, [camera]);
        await checkTabs(48, 922);

        await page.evaluate(() => { window.__polarisIosViewport!.value.keyboardVisibleBottom = 640; });
        await regions(page, [camera]);
        await checkTabs(64, 956 - inset);

        await page.evaluate(() => { window.__polarisIosViewport!.value.keyboardVisibleBottom = 956; });
        await regions(page, [{ kind: 'occlusion', x: 0, y: 930, width: 440, height: 26 }]);
        await checkTabs(48, 922);
        await regions(page, [{ kind: 'occlusion', x: 0, y: 910, width: 80, height: 46 }]);
        expect(await page.locator('html').getAttribute('data-ios-bottom-nav-edge')).toBeNull();

        await page.setViewportSize({ width: 440, height: 922 });
        await regions(page, []);
        await checkTabs(64, 888);
        await page.setViewportSize({ width: 440, height: 956 });
        await page.evaluate(() => { window.__polarisIosViewport!.value.bottom = 0; });
        await regions(page, []);
        await checkTabs(64, 956);
      }
    } finally { await page.close(); }
  });

  it('keeps compact UIKit navigation at the bottom even across the Android desktop breakpoint', async () => {
    const page = await fixture();
    try {
      await page.setViewportSize({ width: 1100, height: 800 });
      await settle(page);
      expect(await page.locator('.m-nav').evaluate(el => getComputedStyle(el).position)).toBe('static');
      expect(await page.locator('.m-nav').evaluate(el => getComputedStyle(el).flexDirection)).toBe('row');
      const nav = (await page.locator('.m-nav').boundingBox())!;
      const content = (await page.locator('.m-screen-viewport').boundingBox())!;
      expect(nav.y).toBeGreaterThanOrEqual(content.y + content.height);
      const geometry = await page.locator('.m-nav').evaluate(el => ({
        width: el.clientWidth, scrollWidth: el.scrollWidth,
        bounds: el.getBoundingClientRect().toJSON(),
        items: [...el.querySelectorAll('.m-nav-item')].map(item => item.getBoundingClientRect().toJSON()),
      }));
      measurements.push({ name: 'compact-wide-nav-items', geometry });
      expect(geometry.scrollWidth).toBeLessThanOrEqual(geometry.width);
      expect(await page.locator('.m-nav-item').first().evaluate(el => {
        const indicator = getComputedStyle(el, '::before');
        return { width: indicator.width, height: indicator.height, top: indicator.top };
      })).toEqual({ width: '28px', height: '2px', top: '0px' });
      for (const item of geometry.items) {
        expect(item.left).toBeGreaterThanOrEqual(geometry.bounds.left);
        expect(item.right).toBeLessThanOrEqual(geometry.bounds.right);
      }
      const updateUIKit = (
        pad: boolean, side: string, width: number, height: number, compactWidth = false,
        insets: { left?: number; right?: number } = {},
      ) => page.evaluate(({ pad, side, width, height, compactWidth, insets }) => {
        const root = document.documentElement;
        root.toggleAttribute('data-ios-pad', pad);
        root.dataset.iosHorizontalSizeClass = compactWidth ? 'compact' : 'regular';
        root.dataset.iosVerticalSizeClass = width > height ? 'compact' : 'regular';
        root.dataset.iosVerticalBarSide = side;
        const report = window.__polarisIosViewport!;
        Object.assign(report.value, { width, height, verticalBarSide: side, left: 0, right: 0, ...insets });
        report.sequence += 1;
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      }, { pad, side, width, height, compactWidth, insets });
      await page.setViewportSize({ width: 800, height: 1100 });
      await updateUIKit(true, 'unspecified', 800, 1100); // iPad regular width
      await settle(page);
      expect((await page.locator('.m-nav').boundingBox())!.x).toBeGreaterThan(500);
      await page.setViewportSize({ width: 844, height: 390 });
      await updateUIKit(true, 'unspecified', 844, 390, true); // iPad compact height
      await settle(page);
      expect((await page.locator('.m-nav').boundingBox())!.x).toBeGreaterThan(500);
      await updateUIKit(false, 'unspecified', 844, 390);
      await settle(page);
      expect((await page.locator('.m-nav').boundingBox())!.x).toBe(0);
      expect(await page.locator('.m-page').evaluate(el => {
        const style = getComputedStyle(el);
        return [style.paddingTop, style.paddingBottom];
      })).toEqual(['12px', '12px']);
      const phoneNav = page.locator('.m-nav');
      for (const side of ['left', 'right'] as const) {
        await updateUIKit(false, 'unspecified', 844, 390, false, { [side]: 59 });
        await settle(page);
        const railSide = side === 'left' ? 'right' : 'left';
        expect(await page.locator('html').getAttribute('data-mobile-navigation-rail')).toBe(railSide);
        expect((await phoneNav.boundingBox())!).toMatchObject({ x: railSide === 'left' ? 0 : 783, width: 61 });
        const inset = await page.locator('.m-page').evaluate((el, side) =>
          parseFloat(side === 'left' ? getComputedStyle(el).paddingLeft : getComputedStyle(el).paddingRight), side);
        expect(inset).toBeGreaterThanOrEqual(59);
        await observe(page, `phone-landscape-cutout-${side}`, ['.m-nav', '.m-nav-item', '.m-screen-viewport', '.m-page']);
      }
      await updateUIKit(false, 'right', 844, 390, false, { right: 59 });
      await settle(page);
      expect((await page.locator('.m-nav').boundingBox())!.x).toBeGreaterThan(500);
      // Transition from the side to the inner phone's portrait viewport.
      await page.evaluate(() => {
        window.__polarisIosViewport!.value.bottom = 34;
        document.querySelector('.m-nav-item:last-child')!.setAttribute('aria-current', 'page');
      });
      const bar = page.locator('.m-nav');
      const selected = bar.locator('[aria-current="page"]');
      for (const [width, height, scale, left, right] of [
        [740, 900, 1, 0, 0], [740, 900, 1, 59, 0], [740, 900, 1, 0, 59],
        [669, 951, 1, 0, 0], [669, 951, 2, 0, 0],
      ]) {
        await page.setViewportSize({ width, height });
        await page.locator('html').evaluate((el, size) => el.style.setProperty('--font-scale', String(size)), scale);
        await updateUIKit(false, 'unspecified', width, height, false, { left, right });
        await settle(page);
        expect(await bar.evaluate(el => {
          const { x, width, bottom } = el.getBoundingClientRect();
          return { direction: getComputedStyle(el).flexDirection, x, width, bottom };
        })).toEqual({ direction: 'row', x: (width + left - right - 480) / 2, width: 480, bottom: height - 22 });
        expect(await selectedBackground(selected)).toEqual({ bottomGap: 2, outsideHit: false });
        const tabs = await bar.locator('.m-nav-item').evaluateAll((items, { left, right }) => items.map(tab => {
          const box = tab.getBoundingClientRect();
          const icon = tab.querySelector('.m-nav-icon')!.getBoundingClientRect();
          const hit = document.elementFromPoint(box.x + box.width / 2, box.bottom - 1)?.closest('button') === tab;
          return { bottom: box.bottom, width: box.width, height: box.height, hit,
            withinSafeWidth: box.left >= left && box.right <= innerWidth - right,
            iconFits: icon.top >= box.top && icon.bottom <= box.bottom && icon.width <= box.width,
            hasName: Boolean(tab.getAttribute('aria-label')) && !tab.textContent?.trim() };
        }), { left, right });
        expect(tabs).toHaveLength(5);
        for (const tab of tabs) {
          expect(tab).toMatchObject({ bottom: height - 34, width: 96, hit: true, withinSafeWidth: true, iconFits: true, hasName: true });
          expect(tab.height).toBeGreaterThanOrEqual(48);
        }
      }
      await regions(page, [{ kind: 'division', orientation: 'vertical', x: 334, y: 0, width: 1, height: 951 }]);
      expect(await selected.evaluate(el => getComputedStyle(el, '::before').height)).toBe('2px');
      await regions(page, []);
      for (const [width, height] of [[669, 951], [740, 900]]) {
        await page.setViewportSize({ width, height });
        await updateUIKit(true, 'unspecified', width, height, true);
        await settle(page);
        expect(await page.locator('html').getAttribute('data-ios-bottom-nav-edge')).toBe('');
        expect(await bar.evaluate(el => {
          const { x, width, bottom } = el.getBoundingClientRect();
          const style = getComputedStyle(el);
          const marker = getComputedStyle(el.querySelector('[aria-current="page"]')!, '::before');
          const surface = getComputedStyle(document.querySelector('.m-pending-slot')!).backgroundColor;
          return { direction: style.flexDirection, x, width, bottom, sameSurface: style.backgroundColor === surface,
            markerWidth: marker.width, markerHeight: marker.height, markerTop: marker.top };
        })).toEqual({ direction: 'row', x: 0, width, bottom: height, sameSurface: true,
          markerWidth: '28px', markerHeight: '2px', markerTop: '0px' });
      }
      await page.setViewportSize({ width: 951, height: 669 });
      await updateUIKit(false, 'right', 951, 669);
      await settle(page);
      expect(await bar.evaluate(el => getComputedStyle(el).flexDirection)).toBe('column');
    } finally { await page.close(); }
  });
  it('places Android navigation beside usable landscape or expanded content', async () => {
    const page = await fixture({ platform: 'android' });
    try {
      const nav = page.locator('.m-nav');
      const content = page.locator('.m-screen-viewport');
      const layout = async (width: number, height: number, windowAspectRatio = width / height, fold: ReservedRegion[] = []) => {
        await page.setViewportSize({ width, height });
        await page.evaluate(({ width, height, windowAspectRatio, fold }) => {
          window.__polarisAndroidViewport = { sequence: (window.__polarisAndroidViewport?.sequence ?? 0) + 1,
            value: { width, height, windowAspectRatio, verticalBarSide: 'unspecified', reservedRegions: fold } };
          window.dispatchEvent(new Event('polaris-android-viewport-change'));
        }, { width, height, windowAspectRatio, fold });
        await settle(page);
        return nav.evaluate(el => getComputedStyle(el).flexDirection);
      };
      expect(await layout(1100, 800, 1.2)).toBe('column'); // existing wide tablet layout
      expect(await layout(1000, 630)).toBe('column');
      expect(await layout(1024, 630)).toBe('column');
      expect(await layout(650, 600)).toBe('row');
      expect(await layout(370, 240)).toBe('row'); // narrow split window
      expect(await layout(411, 280, 411 / 923)).toBe('row'); // portrait under IME
      expect(await layout(1100, 800, 1100 / 800, [{ kind: 'division', orientation: 'horizontal', x: 0, y: 400, width: 1100, height: 1 }])).toBe('row');
      expect(await layout(490, 230)).toBe('column');
      await nav.getByRole('button', { name: 'Settings' }).click(); // scrolls into the short rail
      await page.evaluate(() => {
        const root = document.documentElement;
        root.dir = 'rtl';
        root.style.setProperty('--safe-l', '66px');
        root.style.setProperty('--safe-t', '24px');
        root.style.setProperty('--safe-b', '24px');
      });
      expect(await layout(923, 411, 411 / 923)).toBe('row');
      const contentWithBottomNav = (await content.boundingBox())!.height;
      const bottomNavHeight = (await nav.boundingBox())!.height;
      expect(await layout(923, 411)).toBe('column');
      expect(await nav.evaluate(el => getComputedStyle(el).position)).toBe('fixed');
      expect((await nav.boundingBox())!).toMatchObject({ x: 859, width: 64 });
      expect((await nav.getByRole('button').first().boundingBox())!.y).toBeGreaterThanOrEqual(24);
      const viewport = (await content.boundingBox())!;
      expect(viewport).toMatchObject({ x: 0, width: 859 });
      expect(viewport.height - contentWithBottomNav).toBe(bottomNavHeight);
      expect(await page.locator('.m-page').evaluate(el => parseFloat(getComputedStyle(el).paddingLeft))).toBeGreaterThanOrEqual(66);
      await nav.getByRole('button', { name: 'Settings' }).click();
      await observe(page, 'android-cutout-left', ['.m-nav', '.m-nav-item', '.m-screen-viewport', '.m-page']);
      // The native insets can arrive after the window/orientation event.
      await page.evaluate(() => {
        const root = document.documentElement;
        root.style.setProperty('--safe-l', '0px');
        root.style.setProperty('--safe-r', '66px');
        window.dispatchEvent(new Event('polaris-android-viewport-change'));
      });
      await settle(page);
      expect((await nav.boundingBox())!).toMatchObject({ x: 0, width: 64 });
      expect((await content.boundingBox())!).toMatchObject({ x: 64, width: 859 });
      expect(await page.locator('.m-page').evaluate(el => parseFloat(getComputedStyle(el).paddingRight))).toBeGreaterThanOrEqual(66);
      await observe(page, 'android-cutout-right', ['.m-nav', '.m-nav-item', '.m-screen-viewport', '.m-page']);
      await page.locator('.m-pending-slot').evaluate(el => el.replaceChildren());
      expect(await content.evaluate(el => el.getBoundingClientRect().bottom)).toBe(387); // 411px less the 24px system inset.
      await page.evaluate(() => {
        document.querySelector<HTMLElement>('.m-shell')!.dataset.navigation = 'hidden';
        document.querySelector('.m-nav')!.remove();
      });
      expect((await content.boundingBox())!.x).toBe(0);
    } finally { await page.close(); }
  });
  it('keeps the connection status, action and empty chart readable at maximum text scaling', async () => {
    const page = await fixture();
    try {
      await page.setViewportSize({ width: 390, height: 844 });
      await page.evaluate(() => {
        document.documentElement.style.setProperty('--font-scale', '3.12');
        const chart = document.createElement('div');
        chart.className = 'h-plotwrap empty';
        chart.innerHTML = '<div class="h-empty">No traffic samples are available while disconnected</div>';
        document.querySelector('.m-page')!.append(chart);
      });
      await settle(page);
      const status = (await page.locator('.h-runchip').boundingBox())!;
      const action = (await page.locator('.h-connect-action').boundingBox())!;
      expect(status.x + status.width).toBeLessThanOrEqual(action.x);
      expect(action.width).toBeGreaterThanOrEqual(44);
      const chart = (await page.locator('.h-plotwrap').boundingBox())!;
      const message = (await page.locator('.h-empty').boundingBox())!;
      expect(message.y).toBeGreaterThanOrEqual(chart.y);
      expect(message.y + message.height).toBeLessThanOrEqual(chart.y + chart.height);
    } finally { await page.close(); }
  });

  it.each(['ltr','rtl'])('physical bar side is identical under %s text direction', async (dir) => {
    for (const side of ['left','right']) {
      const page = await fixture({ dir, side });
      try {
        await page.evaluate(() => {
          document.documentElement.style.setProperty('--safe-l', '12px');
          document.documentElement.style.setProperty('--safe-r', '28px');
        });
        await settle(page);
        const nav = (await page.locator('.m-nav').boundingBox())!, scroll = (await page.locator('.m-scroll').boundingBox())!;
        expect(side === 'left' ? nav.x + nav.width <= scroll.x + 1 : nav.x >= scroll.x + scroll.width - 1).toBe(true);
        expect(await page.locator('.m-scroll').evaluate((el) => getComputedStyle(el).direction)).toBe(dir);
        const padding = await page.locator('.m-nav').evaluate((el) => [getComputedStyle(el).paddingLeft, getComputedStyle(el).paddingRight]);
        expect(padding).toEqual(side === 'left' ? ['12px','0px'] : ['0px','28px']);
        const indicator = await page.locator('.m-nav-item').first().evaluate((el, language) => {
          document.documentElement.lang = language;
          el.setAttribute('aria-current', 'page');
          const css = getComputedStyle(el, '::before');
          return { left: parseFloat(css.left), right: parseFloat(css.right), width: parseFloat(css.width),
            height: parseFloat(css.height) };
        }, dir === 'rtl' ? 'fa' : 'en');
        expect(indicator[side === 'left' ? 'right' : 'left'], `${side} side, ${dir} text`).toBe(0);
        expect(indicator.width).toBe(2);
        expect(indicator.height).toBe(28);
        const remainingInsets = await page.locator('.m-screen-viewport').evaluate(el =>
          ['--safe-l', '--safe-r'].map(prop => getComputedStyle(el).getPropertyValue(prop).trim()));
        expect(remainingInsets).toEqual(side === 'left' ? ['0px','28px'] : ['12px','0px']);
        await observe(page, `physical-side-${side}-${dir}`, ['.m-nav','.m-scroll']);
      } finally { await page.close(); }
    }
  });

  it.each([
    { width: 466, height: 678, side: 'right', dir: 'ltr', clearBottom: 654 },
    { width: 951, height: 669, side: 'left', dir: 'rtl', clearBottom: 284 },
  ] as const)('uses an unobscured UIKit guide at $width px on the $side', async ({
    width, height, side, dir, clearBottom,
  }) => {
    const page = await fixture({ side, dir });
    try {
      await page.setViewportSize({ width, height });
      const x = side === 'left' ? 14 : width - 94;
      const frame = { x, y: 0, width: 80, height };
      const statusBar = { x, y: 20, width: 80, height: 129 };
      const camera = { kind: 'occlusion' as const, x: x + 20, y: 130, width: 40, height: 34 };
      await page.evaluate(({ width, height, side, clearBottom, frame, statusBar, camera }) => {
        window.__polarisIosViewport = { sequence: 2, value: { width, height, verticalBarSide: side,
          top: 12, [side]: 84, bottom: 24, keyboardVisibleBottom: clearBottom,
          verticalBarLayout: { frame, statusBar }, reservedRegions: [camera] } };
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      }, { width, height, side, clearBottom, frame, statusBar, camera });
      await settle(page);
      const nav = page.locator('.m-nav'), scroller = page.locator('.m-screen-viewport');
      const bounds = (await nav.boundingBox())!;
      expect(bounds).toMatchObject({ x, y: 164, width: 80, height: clearBottom - 164 });
      expect((await scroller.boundingBox())!.width).toBe(width - 94);
      expect(await overlaps(page, '.m-nav', [camera, { kind: 'occlusion', ...statusBar }])).toBe(false);
      const tabs = nav.locator('.m-nav-tabs');
      const group = (await tabs.boundingBox())!;
      expect(group).toMatchObject({ x: side === 'left' ? x : x + 32, width: 48 });
      const first = (await nav.getByRole('button', { name: 'Home' }).boundingBox())!;
      expect(first).toMatchObject({ x: group.x, width: 48 });
      expect(first.height).toBeGreaterThanOrEqual(48);
      await expect(nav.getByRole('button', { name: 'Connections' }).count()).resolves.toBe(1);
      const last = nav.getByRole('button', { name: 'Settings' });
      expect(first.y > bounds.y).toBe(clearBottom > 300);
      if (clearBottom > 300) {
        expect(group.height).toBeLessThan(bounds.height);
        expect(group.y + group.height).toBe(clearBottom);
      } else {
        await last.click();
        expect(await nav.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
      }
      for (const theme of ['light', 'dark']) {
        await page.keyboard.press('Tab');
        const paint = await nav.evaluate((el, theme) => {
          document.documentElement.dataset.theme = theme;
          const active = el.querySelector<HTMLButtonElement>('.m-nav-item')!;
          active.setAttribute('aria-current', 'page');
          active.focus();
          const css = getComputedStyle(el), button = getComputedStyle(active);
          const capsule = getComputedStyle(el.querySelector('.m-nav-tabs')!);
          return { background: css.backgroundColor, image: css.backgroundImage,
            borders: [css.borderLeftWidth, css.borderRightWidth], active: button.backgroundColor,
            capsule: capsule.backgroundColor, radius: capsule.borderRadius,
            focus: active.matches(':focus-visible') ? button.outlineStyle : null };
        }, theme);
        expect(paint).toMatchObject({ background: 'rgba(0, 0, 0, 0)', image: 'none', borders: ['0px', '0px'], radius: '24px' });
        expect(paint.capsule).not.toBe(paint.background);
        expect(paint.active).not.toBe(paint.capsule);
        expect(paint.focus).toBe('solid');
        await observe(page, `duo-${side}-${theme}`, ['.m-nav', '.m-nav-tabs', '.m-nav-item', '.m-screen-viewport']);
      }

      // A status bar that consumes the guide and a missing guide both leave the original nav available.
      for (const layout of [{ frame, statusBar: frame }, undefined]) {
        await page.evaluate(layout => {
          const viewport = window.__polarisIosViewport!;
          viewport.value.verticalBarLayout = layout;
          viewport.sequence += 1;
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        }, layout);
        await settle(page);
        expect(await page.locator('html').getAttribute('data-ios-native-bar')).toBeNull();
        expect(await tabs.evaluate(el => getComputedStyle(el).display)).toBe('contents');
        expect((await nav.boundingBox())!.width).toBe(145);
        expect(await nav.evaluate(el => {
          const css = getComputedStyle(el);
          return [css.backgroundColor, css.borderLeftColor, css.borderRightColor];
        })).toEqual(Array(3).fill('rgba(0, 0, 0, 0)'));
      }
    } finally { await page.close(); }
  });

  it.each(['ios', 'android'])('%s places the two home lanes in the usable book panes', async (platform) => {
    const page = await fixture({ platform });
    try {
      await page.locator('.m-page section').evaluate(el => {
        el.insertAdjacentHTML('beforeend', '<div class="h-flow"><div class="h-home-lane">First lane<div class="h-sheet">Exit picker</div></div><div class="h-home-lane">Second lane<div class="h-sheet">Ranking</div></div></div>');
      });
      const lanes = page.locator('.h-home-lane');
      const flow = page.locator('.h-flow');
      const sheets = page.locator('.h-home-lane .h-sheet');
      const layout = async (width: number, hinge: ReservedRegion | null, dir = 'ltr') => {
        await page.setViewportSize({ width, height: 800 });
        await page.evaluate(({ platform, width, hinge, dir }) => {
          const prior = platform === 'ios' ? window.__polarisIosViewport : window.__polarisAndroidViewport;
          const snapshot = { sequence: (prior?.sequence ?? 0) + 1,
            value: { width, height: 800, verticalBarSide: 'unspecified' as const, reservedRegions: hinge ? [hinge] : [] } };
          if (platform === 'ios') window.__polarisIosViewport = snapshot;
          else window.__polarisAndroidViewport = snapshot;
          document.documentElement.dir = dir;
          window.dispatchEvent(new Event(`polaris-${platform}-viewport-change`));
        }, { platform, width, hinge, dir });
        await settle(page);
        return Promise.all((await lanes.all()).map(async (lane, index) => {
          const box = (await lane.boundingBox())!;
          if (hinge) {
            const panel = (await sheets.nth(index).boundingBox())!;
            expect(panel.x).toBeGreaterThanOrEqual(box.x);
            expect(panel.x + panel.width).toBeLessThanOrEqual(box.x + box.width);
          }
          return box;
        }));
      };
      const hinge: ReservedRegion = { kind: 'division', orientation: 'vertical', x: 526, y: 0, width: 48, height: 800 };
      const [first, second] = await layout(1100, hinge);
      expect(first.x + first.width).toBeLessThanOrEqual(526);
      expect(second.x).toBeGreaterThanOrEqual(574);
      expect(first.y).toBe(second.y);
      const [right, left] = await layout(1100, { ...hinge, width: 0 }, 'rtl');
      expect(right.x).toBeGreaterThanOrEqual(526);
      expect(left.x + left.width).toBeLessThanOrEqual(526);
      const [upper, lower] = await layout(1100, { ...hinge, x: 260 }, 'rtl');
      expect(upper.x).toBeGreaterThanOrEqual(308);
      expect(upper.x).toBe(lower.x);
      expect(upper.y).toBeLessThan(lower.y);
      await layout(640, null);
      expect(await flow.getAttribute('data-home-book')).toBeNull();
      expect(await flow.evaluate(el => el.style.getPropertyValue('--home-book-columns'))).toBe('');
      expect(await lanes.first().evaluate(el => el.style.getPropertyValue('--home-sheet-left'))).toBe('');
    } finally { await page.close(); }
  });

  it('tabletop keeps content, pending actions and navigation above the fold without replacing the scroll node', async () => {
    const page = await fixture({ side: 'right' });
    try {
      const before = await page.locator('.m-scroll').boundingBox();
      await page.evaluate(() => { const el = document.querySelector<HTMLElement>('.m-scroll')!; el.scrollTo({ top: 250, behavior: 'instant' }); (window as unknown as { savedScroll: Element }).savedScroll = el; });
      const value: ReservedRegion[] = [{ kind: 'division', x: 0, y: 400, width: 800, height: 0 }];
      await regions(page, value);
      expect(await overlaps(page, '.m-nav', value)).toBe(false);
      expect(await page.locator('.m-nav').evaluate(el => getComputedStyle(el).flexDirection)).toBe('row');
      for (const selector of ['.m-shell', '.m-scroll', '.m-pending-slot', '.m-nav']) {
        const bounds = (await page.locator(selector).boundingBox())!;
        expect(bounds.y + bounds.height).toBeLessThanOrEqual(400);
      }
      expect(await page.locator('html').getAttribute('data-fold-posture')).toBe('tabletop');
      expect(await page.evaluate(() => (window as unknown as { savedScroll: Element }).savedScroll === document.querySelector('.m-scroll'))).toBe(true);
      expect(await page.locator('.m-scroll').evaluate((el) => el.scrollTop)).toBe(250);
      await page.locator('.m-page section').evaluate(el => {
        el.insertAdjacentHTML('beforeend', '<div class="h-flow"><div class="h-home-lane">First lane</div><div class="h-home-lane"><button>Last card</button></div></div>');
      });
      const lastCard = page.getByRole('button', { name: 'Last card' });
      await lastCard.click();
      const lastBounds = (await lastCard.boundingBox())!;
      expect(lastBounds.y + lastBounds.height).toBeLessThan(400);
      await regions(page, []);
      expect(await page.locator('html').getAttribute('data-fold-posture')).toBeNull();
      expect(await page.locator('.m-scroll').boundingBox()).toEqual(before);
    } finally { await page.close(); }
  });

  it.each(['ios','android'])('%s tabletop bounds the page and lock controls without pinning modal hosts above the hinge', async (platform) => {
    const page = await fixture({ platform, withForm: true });
    try {
      await page.setViewportSize({ width: 1100, height: 800 });
      await page.evaluate((os) => {
        document.body.insertAdjacentHTML('beforeend', '<div class="m-select-layer"><button>Select</button></div><div data-overlay="privacy-lock" style="position:fixed;inset:0;background:hsl(var(--bg));z-index:90"><div class="m-lock-viewport"><div class="m-lock-content"><input value="lock draft"></div></div></div>');
        const snapshot = { sequence: 2, value: { width: 2200, height: 1600,
          verticalBarSide: 'unspecified' as const,
          reservedRegions: [{ kind: 'division' as const, x: 0, y: 780, width: 2200, height: 40 }] } };
        if (os === 'ios') window.__polarisIosViewport = snapshot;
        else window.__polarisAndroidViewport = snapshot;
        window.dispatchEvent(new Event(`polaris-${os}-viewport-change`));
      }, platform);
      await settle(page);
      expect(await page.locator('html').getAttribute('data-fold-posture')).toBe('tabletop');
      for (const selector of ['.m-shell','.m-nav','.m-pending-slot','.m-lock-viewport']) {
        const bounds = (await page.locator(selector).boundingBox())!;
        expect(bounds.y + bounds.height).toBeLessThanOrEqual(390);
      }
      expect(await page.locator('[data-overlay="privacy-lock"]').boundingBox()).toEqual({ x: 0, y: 0, width: 1100, height: 800 });
      // Modal cards and their full-window scrims are exercised with the
      // mounted shared sheet in sheet-focus.browser.test.ts.
      if (platform === 'android') {
        // Window-space hinge and pane, with independent WebView origin and DOM pan.
        const layouts = [
          { viewport: [0, 0, 800], pane: [150, 650] },
          { viewport: [0, 36, 324], pane: [150, 174] },
          { viewport: [12, 36, 264], pane: [150, 126] },
          { viewport: [0, 0, 180], pane: [0, 114] },
          { viewport: [0, 0, 130], pane: [0, 114] },
          { viewport: [0, 0, 800], pane: [0, 380], hinge: [380, 420] },
          { viewport: [350, 0, 450], pane: [420, 380], hinge: [380, 420] },
          { viewport: [400, 0, 400], pane: [420, 380], hinge: [380, 420] },
          { viewport: [420, 0, 380], pane: [420, 380], hinge: [380, 420] },
          { viewport: [0, 0, 800], pane: [150, 650] },
        ];
        for (const { viewport: [hostTop, pan, height], pane: [paneTop, paneHeight], hinge: [hingeStart, hingeEnd] = [114, 150] } of layouts) {
          await page.evaluate(({ hostTop, pan, height, hingeStart, hingeEnd }) => {
            const root = document.documentElement;
            root.style.setProperty('--safe-t', '32px');
            root.style.setProperty('--safe-b', '24px');
            root.style.setProperty('--m-vv-top', `${pan}px`);
            root.style.setProperty('--m-vv-height', `${height}px`);
            Object.defineProperties(window.visualViewport!, {
              offsetTop: { configurable: true, value: pan }, height: { configurable: true, value: height },
            });
            const snapshot = window.__polarisAndroidViewport!;
            snapshot.value.height = height * 2;
            const hingeTop = Math.max(0, hingeStart - hostTop), hingeBottom = Math.min(height, hingeEnd - hostTop);
            snapshot.value.reservedRegions = hingeBottom > hingeTop ? [{ kind: 'division', orientation: 'horizontal', x: 0,
              y: hingeTop * 2, width: 2200, height: (hingeBottom - hingeTop) * 2, isFlatHinge: true }] : [];
            snapshot.sequence += 1;
            window.dispatchEvent(new Event('polaris-android-viewport-change'));
          }, { hostTop, pan, height, hingeStart, hingeEnd });
          await settle(page);
          // The hinge must only hit the full privacy scrim, even after an internal pan.
          const hingeHitY = Math.min(hingeEnd, hostTop + height) - 1;
          if (hingeHitY >= Math.max(hingeStart, hostTop)) {
            expect(await page.evaluate((layoutY) => document.elementFromPoint(550, layoutY)?.getAttribute('data-overlay'),
              hingeHitY - hostTop + pan)).toBe('privacy-lock');
          } else expect(await page.locator('html').getAttribute('data-fold-posture')).toBeNull();
          for (const selector of ['.m-shell', '.m-lock-viewport']) {
            const bounds = (await page.locator(selector).boundingBox())!;
            expect([bounds.y - pan + hostTop, bounds.height]).toEqual([paneTop, paneHeight]);
          }
          if (pan) {
            expect(await page.locator('.m-lock-content input').evaluate((el, { hostTop, pan, height, hingeEnd }) => {
              const { left, width, top, bottom } = el.getBoundingClientRect();
              const physicalTop = top - pan + hostTop, physicalBottom = bottom - pan + hostTop;
              return physicalTop >= hingeEnd && physicalBottom <= hostTop + height &&
                document.elementFromPoint(left + width / 2, (top + bottom) / 2) === el;
            }, { hostTop, pan, height, hingeEnd })).toBe(true);
          }
          expect(await page.locator('[data-overlay="privacy-lock"]').boundingBox()).toEqual({ x: 0, y: 0, width: 1100, height: 800 });
        }
        const input = (await page.locator('.m-lock-content input').boundingBox())!;
        expect(input.y).toBeGreaterThanOrEqual(150);
        expect(input.y + input.height).toBeLessThanOrEqual(800 - 24);
        await page.locator('[data-overlay="privacy-lock"],.m-select-layer,.m-form-layer').evaluateAll(layers => {
          for (const layer of layers as HTMLElement[]) layer.style.visibility = 'hidden';
        });
        for (const selector of ['.h-connect-action', '.m-pending-btn', '.m-nav-item:last-child']) {
          expect(await page.locator(selector).evaluate(el => {
            const { x, y, width, height } = el.getBoundingClientRect();
            return y >= 150 && y + height <= 800 - 24 && el.contains(document.elementFromPoint(x + width / 2, y + height / 2));
          })).toBe(true);
        }
        expect(await page.locator('.m-scroll').evaluate(el => el.scrollTop)).toBe(0);
      } else {
        await page.evaluate(() => {
          window.__polarisIosViewport!.value.keyboardVisibleBottom = 600;
          Object.defineProperty(window.visualViewport!, 'height', { configurable: true, get: () => 300 });
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        });
        await settle(page);
        for (const selector of ['.m-shell','.m-lock-viewport']) {
          const bounds = (await page.locator(selector).boundingBox())!;
          expect(bounds.y + bounds.height).toBeLessThanOrEqual(300);
        }
      }
      await page.evaluate((os) => {
        const snapshot = os === 'ios' ? window.__polarisIosViewport! : window.__polarisAndroidViewport!;
        snapshot.value.reservedRegions = [];
        snapshot.sequence += 1;
        window.dispatchEvent(new Event(`polaris-${os}-viewport-change`));
      }, platform);
      await settle(page);
      expect(await page.locator('html').getAttribute('data-fold-posture')).toBeNull();
      expect(await page.locator('html').getAttribute('data-fold-lower-pane')).toBeNull();
      expect(await page.locator('#draft').inputValue()).toBe('original');
    } finally { await page.close(); }
  });

  it('multiple regions move the same form panel, retaining draft, focus and its scroll DOM', async () => {
    const page = await fixture({ withForm: true });
    try {
      await page.locator('#draft').fill('unsaved draft');
      await page.evaluate(() => { (window as unknown as { savedDraft: Element }).savedDraft = document.querySelector('#draft')!; });
      const value: ReservedRegion[] = [
        { kind: 'division', x: 400, y: 0, width: 0, height: 800 },
        { kind: 'occlusion', x: 0, y: 400, width: 400, height: 400 },
      ];
      await regions(page, value);
      expect(await overlaps(page, '.m-form-panel', value)).toBe(false);
      expect(await page.locator('#draft').inputValue()).toBe('unsaved draft');
      expect(await page.evaluate(() => document.activeElement === (window as unknown as { savedDraft: Element }).savedDraft)).toBe(true);
      await observe(page, 'multi-regions-retain-draft-focus', ['.m-form-layer','.m-form-panel','#draft','.m-scroll']);
      await regions(page, []);
      expect(await page.locator('.m-form-panel').evaluate((el) => el.hasAttribute('data-ios-reserved-adjusted'))).toBe(false);
      expect(await page.locator('#draft').inputValue()).toBe('unsaved draft');
      expect(await page.evaluate(() => (window as unknown as { savedDraft: Element }).savedDraft === document.querySelector('#draft'))).toBe(true);
    } finally { await page.close(); }
  });

  it('book sheets follow the physical UIKit bar in RTL and fall back when its pane is blocked', async () => {
    const page = await fixture({ dir: 'rtl', withForm: true });
    try {
      await page.setViewportSize({ width: 1000, height: 700 });
      await page.locator('.m-page section').evaluate(el => {
        el.insertAdjacentHTML('beforeend', `
          <div class="h-flow"><div class="h-home-lane"><div class="h-sheet">Node picker</div></div><div class="h-home-lane">Second lane</div></div>
          <div class="mc-scrim"><div class="mc-sheet"><button>Log actions</button></div></div>
          <div class="mn-sheet-layer"><div class="mn-sheet"><button class="mn-sheet-btn">Node actions</button></div></div>
          <div class="mr-sheet-scrim"><div class="mr-sheet"><button class="mr-sheet-item">Rule actions</button></div></div>`);
      });
      await page.locator('body').evaluate(el => el.insertAdjacentHTML('beforeend',
        '<div class="m-select-layer"><div class="m-select-panel"><button>Choose one</button></div></div>'));
      await page.locator('#draft').fill('unsaved draft');
      const hinge: ReservedRegion = { kind: 'division', orientation: 'vertical', x: 485, y: 0, width: 30, height: 700 };
      const update = async (side: 'left' | 'right', state: 'guided' | 'blocked' | 'no-guide' | 'unfolded' = 'guided') => {
        await page.evaluate(({ side, state, hinge }) => {
          const snapshot = window.__polarisIosViewport!;
          const folded = state !== 'unfolded';
          Object.assign(snapshot.value, {
            width: 1000, height: 700, verticalBarSide: side,
            verticalBarLayout: state === 'guided' || state === 'blocked'
              ? { frame: { x: side === 'left' ? 0 : 920, y: 0, width: 80, height: 700 } } : undefined,
          });
          document.documentElement.dataset.iosVerticalBarSide = folded ? side : 'unspecified';
          snapshot.value.reservedRegions = folded ? [hinge] : [];
          if (state === 'blocked') snapshot.value.reservedRegions.push({ kind: 'occlusion', x: 80, y: 0, width: 405, height: 700 });
          snapshot.sequence += 1;
          window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        }, { side, state, hinge });
        await settle(page);
      };
      const sheets = ['.h-sheet', '.mc-sheet', '.mn-sheet', '.m-form-panel', '.m-select-panel', '.mr-sheet'];
      for (const side of ['left', 'right'] as const) {
        await update(side);
        for (const selector of sheets) {
          const panel = page.locator(selector);
          const box = (await panel.boundingBox())!;
          expect(box.x, selector).toBeGreaterThanOrEqual(side === 'left' ? 80 : 515);
          expect(box.x + box.width, selector).toBeLessThanOrEqual(side === 'left' ? 485 : 920);
          expect(await panel.getAttribute('data-ios-reserved-unresolved'), selector).toBeNull();
        }
      }
      await update('left', 'blocked');
      for (const selector of ['.m-form-panel', '.mr-sheet']) {
        expect((await page.locator(selector).boundingBox())!.x).toBeGreaterThanOrEqual(515);
      }
      await update('left', 'no-guide');
      const home = page.locator('.h-sheet');
      expect((await home.boundingBox())!.x).toBeGreaterThanOrEqual(515);
      expect(await home.getAttribute('data-ios-reserved-adjusted')).toBeNull();
      await update('left', 'unfolded');
      expect(await page.locator(sheets.join(',')).evaluateAll(panels =>
        panels.every(panel => !panel.hasAttribute('data-ios-reserved-adjusted')))).toBe(true);
      expect(await page.locator('#draft').inputValue()).toBe('unsaved draft');
    } finally { await page.close(); }
  });

  it('an impossible region remains explicitly unresolved without hiding or replacing controls', async () => {
    const page = await fixture({ withForm: true });
    try {
      await regions(page, [{ kind: 'occlusion', x: 0, y: 0, width: 800, height: 800 }]);
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-unresolved')).toBe('true');
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-adjusted')).toBeNull();
      expect(await page.locator('.m-nav-item').count()).toBe(5);
      expect(await page.locator('.m-form-foot button').count()).toBe(2);
      expect(await page.locator('#draft').isVisible()).toBe(true);
      await regions(page, [{ kind: 'occlusion', x: 0, y: 0, width: 800, height: 760 }]);
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-unresolved')).toBe('true');
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-adjusted')).toBeNull();
      await observe(page, 'under-48px-unresolved', ['.m-form-panel','.m-nav','.m-pending-slot']);
    } finally { await page.close(); }
  });

  it('a native transition repairs the connect action without hijacking later user scrolling', async () => {
    const page = await fixture();
    try {
      const target = (await page.locator('[data-write-control="connect"]').boundingBox())!;
      const value: ReservedRegion[] = [{ kind: 'division', x: 0, y: target.y + target.height / 2, width: 800, height: 0 }];
      await regions(page, value);
      expect(await overlaps(page, '[data-write-control="connect"]', value)).toBe(false);
      await page.locator('.m-scroll').evaluate((el) => { el.scrollTo({ top: 420, behavior: 'instant' }); });
      await settle(page);
      expect(await page.locator('.m-scroll').evaluate((el) => el.scrollTop)).toBe(420);
      await observe(page, 'critical-repair-then-user-scroll', ['.m-scroll','[data-write-control="connect"]']);
      await page.locator('.m-scroll').evaluate((el) => el.scrollTo({ top: 0, behavior: 'instant' }));
      await settle(page);
      await regions(page, [{ kind: 'occlusion', x: 0, y: 0, width: 800, height: 800 }]);
      expect(await page.locator('[data-write-control="connect"]').getAttribute('data-ios-reserved-unresolved')).toBe('true');
      await regions(page, []);
      expect(await page.locator('[data-write-control="connect"]').getAttribute('data-ios-reserved-unresolved')).toBeNull();
    } finally { await page.close(); }
  });

  it.each(['ltr','rtl'])('a vertical division uses local action-row flow under %s instead of translating the button over siblings', async (dir) => {
    const page = await fixture({ dir });
    try {
      const target = (await page.locator('[data-write-control="connect"]').boundingBox())!;
      const value: ReservedRegion[] = [{ kind: 'division', x: target.x + target.width / 2, y: 0, width: 0, height: 800 }];
      await regions(page, value);
      await observe(page, `action-row-${dir}`, ['.h-nodetop', '[data-write-control="connect"]'], { regions: value });
      expect(await overlaps(page, '[data-write-control="connect"]', value)).toBe(false);
      expect(await page.locator('.h-nodetop').evaluate((el) => getComputedStyle(el).flexDirection)).toBe('column');
      expect(await page.locator('[data-write-control="connect"]').evaluate((el) => getComputedStyle(el).transform)).toBe('none');
    } finally { await page.close(); }
  });

  it('an RTL panel uses the physical left free region without changing text direction', async () => {
    const page = await fixture({ dir: 'rtl', withForm: true });
    try {
      const value: ReservedRegion[] = [
        { kind: 'division', x: 400, y: 0, width: 0, height: 800 },
        { kind: 'occlusion', x: 400, y: 400, width: 400, height: 400 },
      ];
      await regions(page, value);
      expect(await overlaps(page, '.m-form-panel', value)).toBe(false);
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-unresolved')).toBeNull();
      expect(await page.locator('.m-form-panel').evaluate((el) => getComputedStyle(el).direction)).toBe('rtl');
      const panel = (await page.locator('.m-form-panel').boundingBox())!;
      expect(panel.x + panel.width).toBeLessThanOrEqual(400);
      await observe(page, 'rtl-form-mixed-regions', ['.m-form-layer','.m-form-panel']);
    } finally { await page.close(); }
  });

  it('an RTL node sheet uses the actual scroll containing block and physical left free region', async () => {
    const page = await fixture({ dir: 'rtl' });
    try {
      await page.evaluate(() => document.querySelector('.m-scroll')!.insertAdjacentHTML('beforeend',
        '<div class="mn-sheet-layer"><div class="mn-sheet"><div class="mn-sheet-body" style="height:200px">Node actions</div><button class="mn-sheet-btn">Edit</button></div></div>'));
      await settle(page);
      const value: ReservedRegion[] = [
        { kind: 'division', x: 400, y: 0, width: 0, height: 800 },
        { kind: 'occlusion', x: 400, y: 400, width: 400, height: 400 },
      ];
      await regions(page, value);
      expect(await overlaps(page, '.mn-sheet', value)).toBe(false);
      expect(await page.locator('.mn-sheet').getAttribute('data-ios-reserved-unresolved')).toBeNull();
      const panel = (await page.locator('.mn-sheet').boundingBox())!;
      const owner = (await page.locator('.m-scroll').boundingBox())!;
      expect(panel.x + panel.width).toBeLessThanOrEqual(400);
      expect(panel.y + panel.height).toBeLessThanOrEqual(owner.y + owner.height);
      await observe(page, 'rtl-node-sheet-mixed-regions', ['.m-scroll','.mn-sheet-layer','.mn-sheet']);
    } finally { await page.close(); }
  });

  it('a fixed home sheet derives offsets from its actual CSS anchor and stays above flow navigation', async () => {
    const page = await fixture({ dir: 'rtl' });
    try {
      await page.evaluate(() => document.querySelector('.m-scroll')!.insertAdjacentHTML('beforeend',
        '<section class="h-sheet"><div style="height:200px">Node picker</div><button class="h-sheetclose">Close</button></section>'));
      await settle(page);
      const value: ReservedRegion[] = [
        { kind: 'division', x: 400, y: 0, width: 0, height: 800 },
        { kind: 'occlusion', x: 400, y: 400, width: 400, height: 400 },
      ];
      await regions(page, value);
      expect(await overlaps(page, '.h-sheet', value)).toBe(false);
      expect(await page.locator('.h-sheet').getAttribute('data-ios-reserved-unresolved')).toBeNull();
      const panel = (await page.locator('.h-sheet').boundingBox())!;
      const owner = (await page.locator('.m-scroll').boundingBox())!;
      expect(panel.x + panel.width).toBeLessThanOrEqual(400);
      expect(panel.y + panel.height).toBeLessThanOrEqual(owner.y + owner.height);
      await observe(page, 'fixed-home-sheet-actual-anchor', ['.m-scroll','.h-sheet']);
    } finally { await page.close(); }
  });

  it('Android ignores the same native-looking payload', async () => {
    const page = await fixture({ platform: 'android', withForm: true });
    try {
      const before = await page.locator('.m-form-panel').boundingBox();
      await regions(page, [{ kind: 'division', x: 400, y: 0, width: 0, height: 800 }]);
      expect(await page.locator('.m-form-panel').boundingBox()).toEqual(before);
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-adjusted')).toBeNull();
    } finally { await page.close(); }
  });

  it('the production keyboard initializer and region consumer share scaled coordinates and retain the focused draft', async () => {
    const page = await fixture({ withForm: true });
    try {
      await page.locator('#draft').fill('keyboard draft');
      await page.evaluate(() => {
        for (const [key, value] of Object.entries({ offsetTop: 20, offsetLeft: 0, width: 400, height: 350, scale: 2 }))
          Object.defineProperty(window.visualViewport!, key, { configurable: true, value });
        const style = document.documentElement.style;
        style.setProperty('--ios-keyboard-visible-bottom', '600px');
        style.setProperty('--safe-t', '32px');
        style.setProperty('--safe-b', '40px');
      });
      // Native points => half-size CSS coordinates at this visual scale.
      const native: ReservedRegion[] = [{ kind: 'division', x: 400, y: 0, width: 0, height: 800 }];
      const cssRegions: ReservedRegion[] = [{ kind: 'division', x: 200, y: 20, width: 0, height: 400 }];
      await regions(page, native);
      expect(await overlaps(page, '.m-form-panel', cssRegions)).toBe(false);
      const panel = (await page.locator('.m-form-panel').boundingBox())!;
      expect(panel.y).toBeGreaterThanOrEqual(36); // offset + safe inset, each converted once
      expect(panel.y + panel.height).toBeLessThanOrEqual(320); // offset + keyboard-visible height
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-unresolved')).toBeNull();
      expect(await page.locator('#draft').inputValue()).toBe('keyboard draft');
      expect(await page.locator('#draft').evaluate((el) => document.activeElement === el)).toBe(true);
      const draft = (await page.locator('#draft').boundingBox())!;
      expect(draft.y).toBeGreaterThanOrEqual(panel.y);
      expect(draft.y + draft.height).toBeLessThanOrEqual(panel.y + panel.height);
      await observe(page, 'keyboard-scale-offset-draft-focus', ['.m-form-layer','.m-form-panel','#draft']);
    } finally { await page.close(); }
  });

  it('resamples the same native snapshot after rotation with stale innerWidth and keeps the 110px footer and focus outline visible', async () => {
    const page = await fixture({ withForm: true });
    try {
      await page.locator('#draft').fill('rotation draft');
      await page.setViewportSize({ width: 874, height: 402 });
      await page.evaluate(() => {
        window.__polarisIosViewport = { sequence: 5, value: { width: 874, height: 402,
          verticalBarSide: 'unspecified', reservedRegions: [],
          top: 0, right: 62, bottom: 20, left: 62, keyboardVisibleBottom: 110 } };
        Object.defineProperty(window, 'innerWidth', { configurable: true, value: 402 });
        Object.defineProperty(window, 'innerHeight', { configurable: true, value: 377 });
        for (const [key, value] of Object.entries({ offsetTop: 245.8125, width: 402, height: 31.453125, scale: 1 }))
          Object.defineProperty(window.visualViewport!, key, { configurable: true, value });
        const style = document.documentElement.style;
        style.setProperty('--ios-keyboard-visible-bottom', `${110 * 402 / 874}px`);
        style.setProperty('--safe-l', `${62 * 402 / 874}px`);
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      });
      await settle(page);
      await page.evaluate(() => {
        for (const [key, value] of Object.entries({ offsetTop: 53.65625, width: 874, height: 110 }))
          Object.defineProperty(window.visualViewport!, key, { configurable: true, value });
        Object.defineProperty(window, 'innerHeight', { configurable: true, value: 348 });
        // No new native sequence or native event; a layout resize must resample.
        window.dispatchEvent(new Event('resize'));
      });
      await settle(page);
      const result = await page.evaluate(() => {
        const root = document.documentElement, panel = document.querySelector('.m-form-panel')!;
        const field = document.querySelector('#draft')!, footer = document.querySelector('.m-form-foot')!;
        const css = getComputedStyle(root), fieldCss = getComputedStyle(field);
        const outline = Number.parseFloat(fieldCss.outlineWidth) + Number.parseFloat(fieldCss.outlineOffset);
        return { sequence: window.__polarisIosViewport!.sequence, clientWidth: root.clientWidth, innerWidth,
          keyboard: css.getPropertyValue('--ios-keyboard-visible-bottom'), left: css.getPropertyValue('--safe-l'),
          gap: css.getPropertyValue('--ios-form-viewport-bottom-gap'), height: css.getPropertyValue('--ios-form-viewport-height'),
          panel: panel.getBoundingClientRect().toJSON(), field: field.getBoundingClientRect().toJSON(), outline,
          footer: footer.getBoundingClientRect().toJSON(), position: getComputedStyle(footer).position,
          header: panel.querySelector('.m-form-head')!.getBoundingClientRect().toJSON(),
          headerPosition: getComputedStyle(panel.querySelector('.m-form-head')!).position,
          footerButtons: [...footer.querySelectorAll('button')].map(button => button.getBoundingClientRect().height),
          hitChecks: (() => {
            const r = field.getBoundingClientRect();
            return [[r.x + r.width / 2, r.y + r.height / 2], [r.x + 1, r.y + r.height / 2],
              [r.right - 1, r.y + r.height / 2], [r.x + r.width / 2, r.y + 1], [r.x + r.width / 2, r.bottom - 1]]
              .map(([x, y]) => document.elementFromPoint(x, y) === field);
          })() };
      });
      expect(result).toMatchObject({ sequence: 5, clientWidth: 874, innerWidth: 402,
        keyboard: '110px', left: '62px', gap: '292px', height: '110px', position: 'sticky' });
      measurements.push({ name: '110px-focused-field-paint-occlusion', result });
      expect(result.hitChecks).toEqual([true, true, true, true, true]);
      expect(result.headerPosition).toBe('static');
      expect(result.panel.height).toBe(110);
      expect(result.footerButtons).toEqual([48, 48]);
      expect(result.field.y - result.outline).toBeGreaterThanOrEqual(result.panel.y - 0.1);
      expect(result.field.bottom + result.outline).toBeLessThanOrEqual(result.footer.y + 0.1);
      expect(result.footer.bottom).toBeLessThanOrEqual(53.65625 + 110 + 0.1);
      expect(await page.locator('#draft').inputValue()).toBe('rotation draft');
      expect(await page.locator('#draft').evaluate((el) => document.activeElement === el)).toBe(true);
      await observe(page, 'same-sequence-stale-innerwidth-110px', ['.m-form-layer','.m-form-panel','#draft','.m-form-foot'], result);
    } finally { await page.close(); }
  });

  it('uses layout width for raw insets and half-region mapping during automatic focus zoom', async () => {
    const page = await fixture({ withForm: true });
    try {
      await page.setViewportSize({ width: 402, height: 874 });
      await page.locator('#draft').fill('zoom draft');
      const scale = 1.0671641826629639;
      await page.evaluate((scale) => {
        window.__polarisIosViewport = { sequence: 3, value: { width: 402, height: 874,
          verticalBarSide: 'unspecified', reservedRegions: [{ kind: 'division', x: 201, y: 0, width: 0, height: 874 }],
          top: 62, right: 0, bottom: 34, left: 0, keyboardVisibleBottom: 477 } };
        Object.defineProperty(window, 'innerWidth', { configurable: true, value: 377 });
        Object.defineProperty(window, 'innerHeight', { configurable: true, value: 628 });
        for (const [key, value] of Object.entries({ offsetTop: 245.5, offsetLeft: 12.796875,
          width: 376.6875, height: 446.96875, scale }))
          Object.defineProperty(window.visualViewport!, key, { configurable: true, value });
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      }, scale);
      await settle(page);
      const mapped: ReservedRegion[] = [{ kind: 'division', x: 12.796875 + 201 / scale,
        y: 245.5, width: 0, height: 874 / scale }];
      expect(await overlaps(page, '.m-form-panel', mapped)).toBe(false);
      const result = await page.evaluate(() => {
        const css = getComputedStyle(document.documentElement);
        return { top: css.getPropertyValue('--safe-t'), keyboard: css.getPropertyValue('--ios-keyboard-visible-bottom'),
          fold: Number.parseFloat(css.getPropertyValue('--fold-start')),
          height: Number.parseFloat(css.getPropertyValue('--ios-form-viewport-height')),
          gap: Number.parseFloat(css.getPropertyValue('--ios-form-viewport-bottom-gap')) };
      });
      expect(result.top).toBe('62px');
      expect(result.keyboard).toBe('477px');
      expect(result.fold).toBeCloseTo(mapped[0].x, 5);
      expect(result.height).toBeCloseTo(Math.min(446.96875, 477 / scale), 5);
      expect(result.gap).toBeCloseTo(874 / scale - result.height, 5);
      const panel = (await page.locator('.m-form-panel').boundingBox())!;
      expect(panel.width).toBeLessThanOrEqual(201 / scale + 0.1);
      expect(panel.y).toBeGreaterThanOrEqual(245.5 + 62 / scale - 0.1);
      expect(await page.locator('#draft').inputValue()).toBe('zoom draft');
      expect(await page.locator('#draft').evaluate((el) => document.activeElement === el)).toBe(true);
      await observe(page, 'focus-zoom-layout-width-half-region', ['.m-form-layer','.m-form-panel','#draft'], result);
    } finally { await page.close(); }
  });

  it('a focus-only division collision includes the connect outline outside the button border', async () => {
    const page = await fixture();
    try {
      await page.locator('[data-write-control="connect"]').focus();
      const border = (await page.locator('[data-write-control="connect"]').boundingBox())!;
      const value: ReservedRegion[] = [{ kind: 'division', x: 0, y: border.y + border.height + 1, width: 800, height: 0 }];
      expect(await overlaps(page, '[data-write-control="connect"]', value)).toBe(false);
      await regions(page, value);
      const paintBottom = await page.locator('[data-write-control="connect"]').evaluate((el) => {
        const style = getComputedStyle(el);
        return el.getBoundingClientRect().bottom + Number.parseFloat(style.outlineWidth) + Number.parseFloat(style.outlineOffset);
      });
      expect(paintBottom).toBeLessThanOrEqual(value[0].y);
      expect(await page.locator('[data-write-control="connect"]').getAttribute('data-ios-reserved-unresolved')).toBeNull();
    } finally { await page.close(); }
  });

  it('a panel inserted after the native event is observed, and older sequences cannot replace its geometry', async () => {
    const page = await fixture();
    try {
      const value: ReservedRegion[] = [{ kind: 'division', x: 400, y: 0, width: 0, height: 800 }];
      await regions(page, value);
      await page.evaluate((markup) => document.body.insertAdjacentHTML('beforeend', markup), form);
      await settle(page);
      expect(await overlaps(page, '.m-form-panel', value)).toBe(false);
      const before = await page.locator('.m-form-panel').boundingBox();
      await page.evaluate(() => {
        const snapshot = (window as unknown as { __polarisIosViewport: { sequence: number; value: { reservedRegions: unknown[] } } }).__polarisIosViewport;
        snapshot.sequence = 1;
        snapshot.value.reservedRegions = [];
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      });
      await settle(page);
      expect(await page.locator('.m-form-panel').boundingBox()).toEqual(before);
    } finally { await page.close(); }
  });

  it('old iOS without the native region source preserves its panel geometry', async () => {
    const page = await fixture({ withForm: true });
    try {
      await page.evaluate(() => { document.documentElement.dataset.iosLayoutSource = 'legacy'; });
      const before = await page.locator('.m-form-panel').boundingBox();
      await regions(page, [{ kind: 'division', x: 400, y: 0, width: 0, height: 800 }]);
      expect(await page.locator('.m-form-panel').boundingBox()).toEqual(before);
      expect(await page.locator('.m-form-panel').getAttribute('data-ios-reserved-adjusted')).toBeNull();
    } finally { await page.close(); }
  });

  it('flow chrome reserves space before a toast measures its content-row containing block', async () => {
    const page = await fixture();
    try {
      const value: ReservedRegion[] = [
        { kind: 'division', x: 0, y: 740, width: 800, height: 0 },
        { kind: 'division', x: 0, y: 650, width: 800, height: 0 },
        { kind: 'occlusion', x: 0, y: 500, width: 800, height: 100 },
      ];
      await regions(page, value);
      for (const selector of ['.m-nav','.m-pending-slot','.m-toast-host']) {
        expect(await overlaps(page, selector, value), selector).toBe(false);
        expect(await page.locator(selector).getAttribute('data-ios-reserved-unresolved'), selector).toBeNull();
      }
      const toast = (await page.locator('.m-toast-host').boundingBox())!;
      const content = (await page.locator('.m-scroll').boundingBox())!;
      expect(toast.x).toBeGreaterThanOrEqual(content.x);
      expect(toast.y + toast.height).toBeLessThanOrEqual(content.y + content.height);
    } finally { await page.close(); }
  });

  it('removing a tracked panel clears its constraints; disposal cancels pending work and prevents later writes', async () => {
    const page = await fixture({ withForm: true });
    try {
      await regions(page, [{ kind: 'division', x: 400, y: 0, width: 0, height: 800 }]);
      await page.evaluate(() => {
        const el = document.querySelector('.m-form-panel')!;
        (window as unknown as { removedPanel: Element }).removedPanel = el;
        el.remove();
      });
      await settle(page);
      expect(await page.evaluate(() => (window as unknown as { removedPanel: Element }).removedPanel.getAttribute('data-ios-reserved-adjusted'))).toBeNull();
      await page.evaluate((markup) => {
        document.body.insertAdjacentHTML('beforeend', markup);
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        (window as unknown as { __disposeLayout: () => void }).__disposeLayout();
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
      }, form);
      await settle(page);
      expect(await page.locator('[data-ios-reserved-adjusted]').count()).toBe(0);
      expect(await page.locator('.m-form-panel').getAttribute('style')).toBeNull();
      await regions(page, [{ kind: 'division', x: 200, y: 0, width: 0, height: 800 }]);
      expect(await page.locator('[data-ios-reserved-adjusted]').count()).toBe(0);
    } finally { await page.close(); }
  });

  it.each([300,200])('same geometry preserves blurred form/body and list bottom positions with %ipx local panels', async (height) => {
    const page = await fixture({ withForm: true });
    try {
      await page.locator('.m-form-body').evaluate((el) => el.insertAdjacentHTML('beforeend', '<div style="height:1400px;flex:none">Long fields</div>'));
      await regions(page, [...(height === 300 ? [300,600,740] : [200,400,600,740])].map((y) => ({ kind: 'division', x: 0, y, width: 800, height: 0 })));
      const before = await page.evaluate(() => {
        (document.activeElement as HTMLElement)?.blur();
        return ['.m-form-body','.m-form-panel','.m-scroll'].map((selector) => {
          const el = document.querySelector<HTMLElement>(selector)!;
          el.scrollTo({ top: el.scrollHeight, behavior: 'instant' });
          return el.scrollTop;
        });
      });
      expect(before[height === 300 ? 0 : 1]).toBeGreaterThan(1000);
      expect(before[2]).toBeGreaterThan(1000);
      await page.evaluate(() => {
        window.dispatchEvent(new Event('polaris-ios-viewport-change'));
        document.querySelector('.m-page')!.append(document.createElement('span'));
      });
      await settle(page);
      const after = await page.evaluate(() => ['.m-form-body','.m-form-panel','.m-scroll'].map((selector) => document.querySelector(selector)!.scrollTop));
      expect(after).toEqual(before);
      await observe(page, `bottom-scroll-continuity-${height}`, ['.m-form-panel','.m-form-body','.m-scroll'], { before, after });
    } finally { await page.close(); }
  });
});
