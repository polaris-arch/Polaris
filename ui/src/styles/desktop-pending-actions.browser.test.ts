import path from 'node:path';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';

let browser: Browser;
let origin: string;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('desktop pending actions in the actual App', () => {
  setupViteBrowser(
    'polaris-desktop-actions-',
    path.resolve(import.meta.dirname, '../..'),
    { name: 'desktop-pending-actions' },
    (instance, url) => { browser = instance; origin = url; },
  );

  for (const theme of ['light', 'dark']) {
    for (const [width, language, pair] of [[980, 'zh-CN', false], [1360, 'ru', true]] as const) {
      it(`${theme} ${width}: compact actions stay legible with a visible focus ring`, async () => {
        const page = await browser.newPage({ viewport: { width, height: 740 }, reducedMotion: 'reduce' });
        try {
          await page.goto(origin + '/harness.html?ui-layout-fixture', { waitUntil: 'commit' });
          const bar = page.locator('.win > .shell > .main > .pending-bar.show');
          const primary = bar.locator('.pb-acts > .btn.flow');
          await page.locator('#topo-card').waitFor({ timeout: 70_000 });
          expect(await bar.count()).toBe(0);
          // The harness mocks transport. Seed the real App store with a pending receipt,
          // without invoking Apply or contacting the Core.
          await page.addScriptTag({ type: 'module', content: `
            import { useAppStore } from '/src/store/app-store.ts';
            const app = useAppStore.getState();
            await window.__uiLayoutHarness.language(${JSON.stringify(language)});
            useAppStore.setState({ config: {...app.config, language: ${JSON.stringify(language)}, uiTheme: ${JSON.stringify(theme)}},
              proxyStatus: {running:true, mainGeneration:1} });
            document.documentElement.dataset.theme = ${JSON.stringify(theme)};
            useAppStore.getState().setPendingChanges({
              added: ['layout-18'], modified: [], removed: [], restartDeferred: ${pair},
              ...(${pair} ? {savedSettingsRevertToken: 'fixture-revert'} : {})
            });
          ` });
          await primary.waitFor();
          expect(await bar.locator('.pb-acts > .btn').count()).toBe(pair ? 2 : 1);
          await expect.poll(() => primary.textContent()).toMatch(language === 'zh-CN' ? /立即应用/ : /[А-Яа-я]/);
          if (process.env.POLARIS_PENDING_CAPTURE) {
            await page.screenshot({ path: path.join(process.env.POLARIS_PENDING_CAPTURE, `polaris-pending-reviewed-${width}-${theme}.png`) });
          }
          await page.keyboard.press('Tab');
          await primary.focus(); // Retain the keyboard modality instead of testing pointer focus.
          const metrics = await bar.evaluate((element) => {
            const frame = element.getBoundingClientRect();
            const screenCard = document.querySelector('#topo-card')!.getBoundingClientRect();
            const footer = document.querySelector('.main > .statusbar')!.getBoundingClientRect();
            const buttons = [...element.querySelectorAll<HTMLButtonElement>('.pb-acts > .btn')];
            const action = buttons.find((b) => b.classList.contains('flow'))!;
            const style = getComputedStyle(action);
            // Resolve CSS colors first, then compute WCAG contrast on the displayed pair.
            const canvas = document.createElement('canvas').getContext('2d')!;
            const luminance = (css: string) => {
              canvas.fillStyle = css;
              canvas.fillRect(0, 0, 1, 1);
              const rgb = Array.from(canvas.getImageData(0, 0, 1, 1).data).slice(0, 3);
              const coeff = [0.2126, 0.7152, 0.0722];
              return rgb.reduce((sum, value, i) => {
                const s = value / 255;
                return sum + coeff[i] * (s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4);
              }, 0);
            };
            const pair = [luminance(style.color), luminance(style.backgroundColor)].sort((a, b) => a - b);
            return {
              gap: footer.top - frame.bottom,
              aligned: frame.left === screenCard.left && frame.right === screenCard.right,
              box: buttons.map((button) => {
                const b = button.getBoundingClientRect();
                return { width: b.width, height: b.height, top: b.top - frame.top,
                  bottom: frame.bottom - b.bottom, uncut: button.scrollWidth <= button.clientWidth };
              }),
              radius: style.borderTopLeftRadius,
              contrast: (pair[1] + 0.05) / (pair[0] + 0.05),
              focus: action.matches(':focus-visible') ? parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset) : 0,
            };
          });
          expect(metrics.aligned).toBe(true);
          expect(metrics.gap).toBe(8);
          expect(metrics.radius).toBe('6px');
          expect(metrics.contrast).toBeGreaterThanOrEqual(4.5);
          expect(metrics.focus).toBe(3);
          for (const action of metrics.box) {
            expect(action.height).toBe(28);
            expect(action.width).toBeGreaterThanOrEqual(24);
            expect(action.top).toBe(4);
            expect(action.bottom).toBe(4);
            expect(action.uncut).toBe(true);
          }
        } finally {
          await page.close();
        }
      }, 90_000);
    }
  }
});
