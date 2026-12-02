import { test, expect, type Page } from '@playwright/test';
import { fileURLToPath } from 'node:url';
import { preview, type PreviewServer } from 'vite';

// Existing browser-only App harness and real production CSS/components. No native processes.
declare global {
  interface Window {
    __uiLayoutHarness: {
      settings(screen: string): Promise<void>;
      main(screen: string): Promise<void>;
      language(language: string): Promise<void>;
      connection(running: boolean): Promise<void>;
      stats(): Promise<void>;
      residualSystemProxy(): Promise<void>;
      exitIdentity(running: boolean, actualServerId: string | null, savedServerId: string, auto?: boolean): Promise<void>;
      selection(): string | null;
    };
  }
}
async function open(page: Page, unsupported = true) {
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    return url.hostname === '127.0.0.1' ? route.continue() : route.abort();
  });
  await page.goto(`/harness.html?ui-layout-fixture=1${unsupported ? '&admission=unsupported' : ''}`);
  await page.waitForFunction(() => !!window.__uiLayoutHarness);
  await page.evaluate(() => window.__uiLayoutHarness.language('zh-CN'));
  await expect(page.locator('.statusbar')).toBeVisible();
}

test('Helper upgrades stay in settings while runtime warnings remain visible', async ({ page }) => {
  await open(page, false);
  await expect(page.locator('.toast.warn')).toHaveCount(0);
  await page.evaluate(() => window.__uiLayoutHarness.settings('helper'));
  const helper = page.locator('[data-s="needs-upgrade"]');
  await expect(helper.getByRole('button', { name: '升级提权助手（需授权）' })).toBeEnabled();

  await page.evaluate(() => window.__uiLayoutHarness.residualSystemProxy());
  const toast = page.locator('.toast.warn');
  await expect(toast).toBeVisible();
  await expect(toast.locator('.toast-status-icon')).toBeVisible();
  const colors = await toast.evaluate(element => {
    const probe = document.createElement('span');
    probe.hidden = true;
    probe.style.color = 'hsl(var(--warn))';
    probe.style.borderTopColor = 'hsl(var(--warn)/.36)';
    probe.style.outlineColor = 'hsl(var(--fg))';
    element.append(probe);
    try {
      const expected = getComputedStyle(probe);
      const actual = getComputedStyle(element);
      return {
        actual: {
          icon: getComputedStyle(element.querySelector('.toast-status-icon')!).color,
          border: actual.borderTopColor,
          text: actual.color,
        },
        expected: { icon: expected.color, border: expected.borderTopColor, text: expected.outlineColor },
      };
    } finally { probe.remove(); }
  });
  expect(colors.actual).toEqual(colors.expected);
});

test('unsupported state uses compact warning, spaced actions, original diagnostics and stable rate slots', async ({ page }, info) => {
  await open(page);
  await expect(page.locator('.toast.warn')).toHaveCount(0);
  await page.evaluate(() => window.__uiLayoutHarness.settings('helper'));
  const notice = page.locator('[data-s="admission-unavailable"] .feedback-notice.warning');
  await expect(notice).toBeVisible();
  await expect(notice.getByRole('button', { name: '重新检测' })).toBeVisible();
  const cdp = await page.context().newCDPSession(page);
  const measured = await cdp.send('Runtime.evaluate', { expression: `(() => {
    const notice=document.querySelector('.helper-state .feedback-notice');
    const title=notice.querySelector('.feedback-notice-title');
    return {titleFont:getComputedStyle(title).fontSize, color:getComputedStyle(title).color,
      actionsGap:getComputedStyle(notice.querySelector('.feedback-notice-actions')).gap};
  })()`, returnByValue: true });
  expect(measured.result.value.titleFont).toBe('13px');
  expect(measured.result.value.actionsGap).toBe('8px');
  await notice.getByRole('button', { name: '检查更新' }).click();
  const core = page.locator('#core-info-card');
  await expect(core).toBeVisible();
  const version = core.locator('[data-core-info="bundled"]');
  await expect(version).toHaveText('1.15.0-polaris-alpha.12.7');
  expect(await version.evaluate(el => getComputedStyle(el).fontSize)).toBe('13px');
  await core.getByTestId('core-diagnostics').locator('summary').click();
  await expect(core.getByTestId('core-diagnostics')).toContainText('选定内容标识');
  await expect(core).not.toContainText('fixture-patch-set');
  await core.getByTestId('core-diagnostics').locator('summary').click();
  await core.scrollIntoViewIfNeeded();
  // Disconnected slots stay visible, including after a late historical stats frame.
  await page.evaluate(() => window.__uiLayoutHarness.stats());
  await expect(page.locator('.sb-count .rate-dn')).toHaveText('↓ —');
  await expect(page.locator('.sb-count .rate-up')).toHaveText('↑ —');
  await expect(page.locator('.sb-count .sb-conns b')).toHaveText('—');
  await page.evaluate(() => window.__uiLayoutHarness.connection(true));
  await expect(page.locator('.sb-count .rate-dn')).toHaveText('↓ —');
  await page.evaluate(() => window.__uiLayoutHarness.stats());
  await expect(page.locator('.sb-count[data-stats-available="true"]')).toBeVisible();
  await expect(page.locator('.sb-count .sb-conns b')).toHaveText('3');
  await page.evaluate(() => window.__uiLayoutHarness.connection(false));
  await expect(page.locator('.sb-count .rate-dn')).toHaveText('↓ —');
  await page.evaluate(() => window.__uiLayoutHarness.connection(true));
  await expect(page.locator('.sb-count .rate-dn')).toHaveText('↓ —');
  await page.evaluate(() => window.__uiLayoutHarness.connection(false));
  await info.attach('cdp-compact-warning', { body: JSON.stringify({ version: await cdp.send('Browser.getVersion'), measurements: measured.result.value, layout: await cdp.send('Page.getLayoutMetrics') }), contentType: 'application/json' });
  await cdp.detach();
  await page.screenshot({ path: info.outputPath('core-warning-dark.png') });
});

test('natural default order and sticky locate clear filters and reveal the selected deep batch', async ({ page }, info) => {
  await open(page);
  await page.evaluate(() => window.__uiLayoutHarness.main('nodes'));
  await expect(page.locator('.nd-card').first()).toBeVisible();
  await expect(page.locator('.nd-card .nd-name').nth(0)).toHaveText('JP01');
  await expect(page.locator('.nd-card .nd-name').nth(1)).toHaveText('JP01-H3');
  await expect(page.locator('.nd-card .nd-name').nth(2)).toHaveText('Jp01-MASQUE');
  const locate = page.getByRole('button', { name: '定位当前', exact: true });
  await expect(locate).toBeEnabled();
  const search = page.locator('.node-toolbar input');
  await search.fill('no-such-fixture-node');
  await expect(page.locator('.nd-card')).toHaveCount(0);
  await locate.click();
  await expect(search).toHaveValue('');
  const target = page.locator('[data-node-id="layout-180"]');
  await expect(target).toBeVisible();
  await expect(target).toBeFocused();
  await expect(target).toBeInViewport();
  await expect.poll(async () => {
    const box=await target.boundingBox(), parent=await page.locator('.main-scroll').boundingBox();
    return !!box && !!parent && box.y >= parent.y && box.y + box.height <= parent.y + parent.height + 1;
  }).toBe(true);
  const rect = await target.boundingBox();
  expect(rect).not.toBeNull();
  expect(rect!.y).toBeGreaterThanOrEqual(0);
  expect(rect!.y).toBeLessThan(page.viewportSize()!.height);
  expect(await page.locator('.nd-card').count()).toBeLessThan(320);
  const position = await page.locator('.node-toolbar').evaluate(el => {
    const parent=el.closest('.main-scroll')!.getBoundingClientRect();
    return { top:el.getBoundingClientRect().top,parentTop:parent.top,position:getComputedStyle(el).position };
  });
  expect(position.position).toBe('sticky');
  expect(position.top).toBeGreaterThanOrEqual(position.parentTop - 1);
  // A second locate still works after the first highlight has ended.
  await locate.click();
  await expect(target).toBeFocused();
  await expect.poll(async () => {
    const box=await target.boundingBox(), parent=await page.locator('.main-scroll').boundingBox();
    return !!box && !!parent && box.y >= parent.y && box.y + box.height <= parent.y + parent.height + 1;
  }).toBe(true);
  await page.screenshot({ path: info.outputPath('nodes-locate.png') });
});

test('all desktop screens retain their layout across light/dark and RTL with no page errors', async ({ page }, info) => {
  const errors: string[]=[];
  page.on('pageerror', error => errors.push(error.message));
  await open(page);
  for (const theme of ['light', 'dark']) {
    await page.evaluate(theme => { document.documentElement.dataset.theme=theme; }, theme);
    for (const screen of ['home','nodes','rules','dnsrules','apppolicy','resources','connections','logs']) {
      await page.evaluate(screen => window.__uiLayoutHarness.main(screen), screen);
      await expect(page.locator('.statusbar')).toBeVisible();
      await expect(page.locator('.main-scroll h1').first()).toBeVisible();
      if (screen === 'home') {
        const power = page.locator('#connect-btn');
        await expect(power).toBeEnabled();
        const [connected, hovered, foreground] = await power.evaluate(button => {
          const swatch = button.appendChild(document.createElement('span'));
          const colors = ['--aurora', '--aurora-hi', '--on-aurora'].map(token => {
            swatch.style.color = `hsl(var(${token}))`;
            return getComputedStyle(swatch).color;
          });
          swatch.remove();
          return colors;
        });
        await page.evaluate(() => window.__uiLayoutHarness.connection(true));
        await expect(power).toHaveAttribute('aria-pressed', 'true');
        await expect(power).toHaveCSS('background-color', connected!);
        if (theme === 'dark') expect(foreground).not.toBe('rgb(255, 255, 255)');
        await expect(power.locator('#connect-ic path').first()).toHaveCSS('stroke', foreground!);
        await power.hover();
        await expect(power).toHaveCSS('background-color', hovered!);
        await page.mouse.move(0, 0);
        await page.evaluate(() => window.__uiLayoutHarness.connection(false));
        await expect(power).toHaveAttribute('aria-pressed', 'false');
      }
      if (screen === 'apppolicy' && theme === 'light') {
        const actions = page.locator('#s-apppolicy .phead .acts');
        const master = actions.getByRole('switch');
        const checked = await master.getAttribute('aria-checked');
        expect(checked).toMatch(/^(true|false)$/);
        const add = actions.getByRole('button', { name: '添加自定义应用', exact: true });
        await expect(add).toHaveText('添加');
        await expect(page.getByRole('button', { name: '添加自定义应用', exact: true })).toHaveCount(1);
        await add.click();
        const form = page.getByRole('dialog', { name: '添加自定义应用', exact: true });
        await form.getByRole('button', { name: '关闭', exact: true }).click();
        await expect(form).toBeHidden();
        await expect(master).toHaveAttribute('aria-checked', checked!);
      }
      await page.screenshot({ path: info.outputPath(`${theme}-main-${screen}.png`) });
    }
    for (const screen of ['general','display','network','dns','tun','update','backup','helper','about']) {
      await page.evaluate(screen => window.__uiLayoutHarness.settings(screen), screen);
      await expect(page.locator('.main-scroll h1').first()).toBeVisible();
      await page.screenshot({ path: info.outputPath(`${theme}-settings-${screen}.png`) });
    }
    await page.evaluate(() => window.__uiLayoutHarness.settings('update'));
    await expect(page.locator('#core-info-card')).toBeVisible();
    await page.screenshot({ path: info.outputPath(`update-${theme}.png`) });
  }
  await page.setViewportSize({ width:1024,height:768 });
  await page.evaluate(() => window.__uiLayoutHarness.language('fa'));
  await expect(page.locator('#core-info-card')).toBeVisible();
  const overflow=await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth);
  expect(overflow).toBe(false);
  await page.screenshot({ path: info.outputPath('update-fa-1024.png') });
  expect(errors).toEqual([]);
});


test('locate uses the actual running identity and keeps unknown/Auto exits disabled', async ({ page }) => {
  await open(page);
  await page.evaluate(() => window.__uiLayoutHarness.main('nodes'));
  const locate = page.getByRole('button', { name: '定位当前', exact: true });
  await expect(page.locator('[data-node-id="layout-190"]')).toHaveCount(0);
  await page.evaluate(() => window.__uiLayoutHarness.exitIdentity(true, 'layout-190', 'layout-180'));
  const search = page.locator('.node-toolbar input');
  await search.fill('no-such-fixture-node');
  await locate.click();
  await expect(search).toHaveValue('');
  await expect(page.locator('[data-node-id="layout-190"]')).toBeFocused();
  expect(await page.evaluate(() => window.__uiLayoutHarness.selection())).toBe('layout-180');
  await page.evaluate(() => window.__uiLayoutHarness.exitIdentity(true, null, 'layout-180'));
  await expect(locate).toBeDisabled();
  expect(await page.evaluate(() => document.activeElement?.getAttribute('data-node-id'))).not.toBe('layout-180');
  await page.evaluate(() => window.__uiLayoutHarness.exitIdentity(false, null, 'layout-180'));
  await expect(locate).toBeEnabled();
  await locate.click();
  await expect(page.locator('[data-node-id="layout-180"]')).toBeFocused();
  await page.evaluate(() => window.__uiLayoutHarness.exitIdentity(false, null, 'layout-180', true));
  await expect(locate).toBeDisabled();
  expect(await page.evaluate(() => window.__uiLayoutHarness.selection())).toBe('layout-180');
});

async function expectMobileViewport(page: Page, width: number, fontScale: number, selectors: string[]) {
  const geometry = await page.locator('html').evaluate(root => ({
    width: innerWidth,
    font: getComputedStyle(root).fontSize,
    documentOverflow: root.scrollWidth - root.clientWidth,
    bodyOverflow: document.body.scrollWidth - document.body.clientWidth,
  }));
  expect(geometry).toMatchObject({ width, font: `${16 * fontScale}px` });
  expect(geometry.documentOverflow, 'document overflow').toBeLessThanOrEqual(1);
  expect(geometry.bodyOverflow, 'body overflow').toBeLessThanOrEqual(1);
  for (const selector of selectors) {
    const region = await page.locator(selector).first().evaluate(el => {
      const { left, right } = el.getBoundingClientRect();
      return { left, right, overflow: el.scrollWidth - el.clientWidth, overflowX: getComputedStyle(el).overflowX };
    });
    expect(region.left, selector).toBeGreaterThanOrEqual(-1);
    expect(region.right, selector).toBeLessThanOrEqual(width + 1);
    if (selector === '.mn-segs') expect(region.overflowX, selector).toBe('auto');
    else expect(region.overflow, selector).toBeLessThanOrEqual(1);
  }
}

test.describe('built mobile layout', () => {
  test.use({ isMobile: true, hasTouch: true, deviceScaleFactor: 2, locale: 'zh-CN' });
  let server: PreviewServer;
  test.beforeAll(async () => {
    // The existing UI CI build supplies dist/mobile.html. Preview keeps its production CSP and assets.
    server = await preview({ root: fileURLToPath(new URL('..', import.meta.url)), preview: { host: '127.0.0.1', port: 0 } });
  });
  test.afterAll(async () => { await server?.close(); });

  for (const [width, height, fontScale] of [
    [320, 740, 1], [390, 844, 1], [768, 1024, 1], [768, 440, 1],
    [320, 480, 2], [390, 844, 2], [768, 600, 2],
  ]) {
    test(`mobile viewport and overflow at ${width}×${height} with ${fontScale}× text`, async ({ page }) => {
      const origin = server.resolvedUrls?.local[0];
      if (!origin) throw new Error('Mobile Vite preview did not bind');
      await page.setViewportSize({ width, height });
      await page.goto(new URL('mobile.html', origin).href);
      const nav = page.locator('.m-nav-item');
      await expect(nav.first()).toBeVisible();
      await expect(page.locator('meta[name="viewport"]')).toHaveAttribute('content', /maximum-scale=1\.0.*user-scalable=no.*viewport-fit=cover/);
      await page.evaluate(scale => document.documentElement.style.setProperty('--font-scale', String(scale)), fontScale);
      await expectMobileViewport(page, width, fontScale, ['.m-scroll']);

      for (const label of ['节点', '分流', '活动', '设置']) {
        await test.step(label, async () => {
          const tab = nav.filter({ hasText: label });
          await tab.click();
          await expect(tab).toHaveAttribute('aria-current', 'page');
          const selectors = label === '节点' ? ['.m-scroll', '.mn-segs'] : ['.m-scroll'];
          await expectMobileViewport(page, width, fontScale, selectors);
          if (label === '节点') {
            await page.locator('.mn-seg-label').first().evaluate(el => { el.textContent = 'very_long_subscription_name_without_breaks_'.repeat(30); });
            expect(await page.locator('.mn-segs').evaluate(el => el.scrollWidth - el.clientWidth)).toBeGreaterThan(1);
            await expectMobileViewport(page, width, fontScale, selectors);
          }
        });
      }

      await nav.filter({ hasText: '节点' }).click();
      await page.locator('.mn-act.primary').click();
      await page.locator('.mn-sheet-btn').filter({ hasText: '添加组网接入' }).click();
      await page.locator('.m-info-summary').first().evaluate(el => { el.textContent = '一个很长且没有空格的提示示例'.repeat(12); });
      const form = ['.m-form-panel', '.m-form-body'];
      await expectMobileViewport(page, width, fontScale, form);
      await page.locator('.m-form-choice-btn').filter({ hasText: 'Tailscale' }).click();
      await page.locator('.m-form-hint').first().evaluate(el => { el.textContent = 'long_unbroken_translation_or_host_name_'.repeat(12); });
      const input = page.locator('.m-form-panel input').first();
      await input.fill('long-input-value.example.test'.repeat(8));
      await expect(input).toBeFocused();
      await expectMobileViewport(page, width, fontScale, form);
    });
  }
});
