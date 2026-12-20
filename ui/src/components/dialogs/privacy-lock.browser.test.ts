import { chromium, webkit, type Browser } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import path from 'node:path';
import { beforeAll, afterAll, describe, expect, it } from 'vitest';

// Synthetic in-renderer APIs only. Does not access real privacy settings or a native backend.
const root = path.resolve(import.meta.dirname, '../../..');
const entry = `
import React, { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { emit } from '@tauri-apps/api/event';
import { mockIPC } from '@tauri-apps/api/mocks';
import { Modal } from '/src/components/dialogs/Modal';
import { Csel } from '/src/components/dialogs/Csel';
import LockOverlay from '/src/components/layout/LockOverlay';
import Toaster from '/src/components/layout/Toaster';
import SettingsGeneral from '/src/components/screens/settings/SettingsGeneral';
import { useAppStore } from '/src/store/app-store';
import { useDialogTopLayerStore } from '/src/components/dialogs/dialog-top-layer';
import { api } from '/src/ipc';
import { IPC_CHANNELS } from '/src/domain/ipc-channels';
import { toast } from '/src/lib/error-handler';
import i18n, { i18nReady } from '/src/i18n';
import { DEMO_CONFIG } from '/harness-fixture';
import '/src/styles/index.css';
await i18nReady;
const test = window.__lockTest = {};
const mode = new URLSearchParams(location.search).get('mode');
test.authCalls = 0;
if (mode !== 'cold-start') {
  api.privacy.authMethod = () => new Promise((resolve) => setTimeout(() => resolve({ method: 'password', biometry: null }), 100));
  api.privacy.unlock = async (password) => {
    const ok = password === 'open';
    if (ok) useAppStore.getState().setPrivacyMode(false);
    return { ok };
  };
  api.config.setPrivacyMode = async (value) => useAppStore.getState().setPrivacyMode(value);
  useAppStore.getState().setPrivacyMode(false);
  if (mode === 'system') api.privacy.authMethod = async () => ({ method: 'system', biometry: 'windowsHello' });
  api.privacy.authenticate = async () => { test.authCalls++; throw { code: test.authCode ?? 'PRIVACY_AUTH_CANCELED' }; };
  api.config.getPrivacyMode = async () => useAppStore.getState().privacyMode;
}
test.retries = 0;
test.showToast = (retry) => toast.error('Fixture toast', undefined, {
  sticky: true,
  dismiss: { label: 'Dismiss fixture toast' },
  actions: retry ? [{ label: 'Retry fixture action', onClick: () => { test.retries++; } }] : undefined,
});
const initialGroups = new Set(['first']);
function Select() {
  const options = [{ value: 'a', label: 'Alpha' }, { value: 'b', label: 'Beta' }];
  return mode === 'standalone-grouped'
    ? <Csel value="a" onChange={() => {}} openGroupIds={initialGroups} options={[
        { id: 'first', label: 'First group', options: options.slice(0, 1) },
        { id: 'second', label: 'Second group', options: options.slice(1) },
      ]} />
    : <Csel value="a" onChange={() => {}} options={options} />;
}
function Fixture() {
  const standalone = mode === 'standalone' || mode === 'standalone-grouped';
  const [ids, setIds] = useState(standalone ? [] : ['original']);
  test.lock = () => useAppStore.getState().setPrivacyMode(true);
  test.add = () => setIds((ids) => [...ids, 'late']);
  test.remove = (id) => setIds((ids) => ids.filter((value) => value !== id));
  test.layers = () => useDialogTopLayerStore.getState().els.map((el) => el.id || el.getAttribute('aria-labelledby'));
  return <><button id="background">Background</button>{standalone && <Select />}
    {ids.map((id) => <Modal key={id} icon={null} title={id} titleId={id + '-title'} onClose={() => test.remove(id)} footer={null}>
      <input id={id + '-draft'} defaultValue="private draft" /><Select />
    </Modal>)}<Toaster /><LockOverlay /></>;
}
const root = createRoot(document.getElementById('root'));
if (mode === 'cold-start') {
  const immediate = new URLSearchParams(location.search).get('immediate');
  test.privacyRequests = [];
  test.lock = () => emit(IPC_CHANNELS.EVENT_ENTER_PRIVACY_MODE);
  mockIPC(async (command, payload) => {
    switch (command) {
      case IPC_CHANNELS.RENDERER_READY:
        test.atReady = {
          shielded: !!document.querySelector('#lock-overlay:modal'),
          inert: document.querySelector('.shell')?.hasAttribute('inert'),
          resolved: useAppStore.getState().privacyModeResolved,
          branded: !!document.querySelector('#lock-overlay .lock-mk'),
        };
        return;
      case IPC_CHANNELS.CONFIG_GET_PRIVACY_MODE:
        if (immediate) return { success: true, data: immediate === 'locked' };
        return new Promise(resolve => test.privacyRequests.push(resolve));
      case IPC_CHANNELS.PRIVACY_AUTH_METHOD:
        test.authCalls++;
        return { success: true, data: { method: 'password', biometry: null } };
      case IPC_CHANNELS.PRIVACY_UNLOCK: {
        const ok = payload.password === 'open';
        if (ok) await emit(IPC_CHANNELS.EVENT_EXIT_PRIVACY_MODE);
        return { success: true, data: { ok } };
      }
      case IPC_CHANNELS.CONFIG_GET:
        return { success: true, data: { ...DEMO_CONFIG, language: 'en-US' } };
      case IPC_CHANNELS.PROXY_GET_STATUS:
        return { success: true, data: { running: false } };
      case IPC_CHANNELS.SUBSCRIPTION_CREATE_LIST:
      case IPC_CHANNELS.TAILDROP_TASKS:
        return { success: true, data: [] };
      default:
        return { success: true, data: null };
    }
  }, { shouldMockEvents: true });
  const { default: App } = await import('/src/App');
  root.render(<React.StrictMode><App /></React.StrictMode>);
} else if (mode === 'settings-password') {
  await i18n.changeLanguage('en-US');
  test.settingsWrites = 0;
  api.autoStart.getStatus = async () => false;
  api.privacy.hasPassword = async () => true;
  api.privacy.authMethod = async () => ({ method: 'password', biometry: null });
  api.privacy.unlock = api.privacy.authenticate = api.privacy.setPassword = async () => {
    test.settingsWrites++;
    throw new Error('No writes in password challenge fixture');
  };
  root.render(<SettingsGeneral config={{ autoPrivacyMode: false }} update={async () => { test.settingsWrites++; }} />);
} else root.render(<Fixture />);
`;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1').each([
  ['Chromium', chromium], ['WebKit', webkit],
] as const)('privacy native top layer and Csel: %s', (_name, engine) => {
  let server: ViteDevServer;
  let browser: Browser;
  let origin: string;
  beforeAll(async () => {
    server = await createServer({ root, server: { host: '127.0.0.1', port: 0 }, plugins: [{
      name: 'privacy-lock-fixture',
      resolveId(id) { if (id === '/privacy-lock-fixture.tsx') return id; },
      load(id) { if (id === '/privacy-lock-fixture.tsx') return entry; },
      configureServer(vite) { vite.middlewares.use('/__privacy', async (_req, res) => {
        res.setHeader('Content-Type', 'text/html');
        res.end(await vite.transformIndexHtml('/__privacy', '<html><div id="root"></div><script type="module" src="/privacy-lock-fixture.tsx"></script></html>'));
      }); },
    }] });
    await server.listen();
    const address = server.httpServer!.address();
    if (!address || typeof address === 'string') throw new Error('No test listener');
    origin = `http://127.0.0.1:${address.port}`;
    browser = await engine.launch({
      headless: true,
      executablePath: _name === 'Chromium' ? process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH : undefined,
    });
  }, 30_000);
  afterAll(async () => { await browser?.close(); await server?.close(); });

  it.each(['unlocked', 'locked'])('reveals the resolved desktop without a loading flash: %s', async (outcome) => {
    const page = await browser.newPage();
    try {
      await page.goto(origin + '/__privacy?mode=cold-start&immediate=' + outcome);
      await page.waitForFunction('window.__lockTest?.atReady');
      const locked = outcome === 'locked';
      expect(await page.evaluate('window.__lockTest.atReady')).toEqual({ resolved: true, shielded: locked, inert: locked, branded: locked });
    } finally { await page.close(); }
  }, 15_000);

  it.each(['unlocked', 'locked', 'read failure'] as const)('shields every startup frame until the native result: %s', async (outcome) => {
    const page = await browser.newPage({ locale: 'en-US', reducedMotion: outcome === 'read failure' ? 'reduce' : 'no-preference' });
    type StartupFrame = { shielded: boolean; title: string | null; authControls: number; branded: boolean };
    try {
      await page.addInitScript(() => {
        const frames: StartupFrame[] = [];
        Object.assign(window, { lockStartupFrames: frames });
        const startupMount = new MutationObserver(() => {
          const loading = document.querySelector('#lock-overlay .lock-pending');
          if (!loading) return;
          Object.assign(window, { lockLoadingAtMount: getComputedStyle(loading).visibility });
          startupMount.disconnect();
        });
        startupMount.observe(document, { childList: true, subtree: true });
        function record() {
          if (document.querySelector('.shell')) {
            const dialog = document.querySelector<HTMLDialogElement>('#lock-overlay[open]');
            frames.push({
              shielded: !!dialog && dialog.matches(':modal') &&
                getComputedStyle(dialog).backgroundColor.startsWith('rgb(') &&
                document.querySelector('.shell')!.hasAttribute('inert') &&
                [[4, 4], [innerWidth - 4, innerHeight - 4]].every(([x, y]) =>
                  dialog.contains(document.elementFromPoint(x, y))),
              title: dialog?.getAttribute('aria-label') ?? null,
              authControls: dialog?.querySelectorAll('button, input').length ?? 0,
              branded: !!dialog?.querySelector('.lock-mk'),
            });
          }
          requestAnimationFrame(record);
        }
        requestAnimationFrame(record);
      });
      await page.goto(origin + '/__privacy?mode=cold-start');
      await page.waitForFunction('window.__lockTest?.privacyRequests?.length === 1 && window.lockStartupFrames.length >= 3');
      await page.waitForFunction('window.__lockTest?.atReady');
      expect(await page.evaluate('window.__lockTest.atReady')).toEqual({ resolved: false, shielded: true, inert: true, branded: false });
      const overlay = page.locator('#lock-overlay');
      await page.keyboard.press('Tab');
      await page.keyboard.press('Escape');
      expect(await overlay.isVisible()).toBe(true);
      if (outcome === 'read failure') {
        await page.evaluate('window.__lockTest.privacyRequests[0]({ success: false, error: "Synthetic snapshot failure" })');
        await page.waitForFunction('window.__lockTest.privacyRequests.length === 2');
      }
      const loading = overlay.getByRole('status').filter({ hasText: 'Loading…' });
      await loading.waitFor({ state: 'visible' });
      const frames = await page.evaluate<StartupFrame[]>('window.lockStartupFrames');
      expect(frames.length).toBeGreaterThanOrEqual(3);
      expect(await page.evaluate('window.lockLoadingAtMount')).toBe('hidden');
      expect(frames.every(({ shielded, title, authControls, branded }) =>
        shielded && title === 'Loading…' && authControls === 0 && !branded,
      )).toBe(true);
      expect(await page.evaluate('window.__lockTest.authCalls')).toBe(0);

      // Resolve the first read or the automatic retry, whichever is pending.
      await page.evaluate((locked) => {
        const { privacyRequests } = (window as unknown as { __lockTest: { privacyRequests: Array<(value: unknown) => void> } }).__lockTest;
        privacyRequests[privacyRequests.length - 1]({ success: true, data: locked });
      }, outcome === 'locked');
      if (outcome !== 'locked') {
        await overlay.waitFor({ state: 'detached' });
        expect(await page.locator('.shell').getAttribute('inert')).toBeNull();
        expect(await page.evaluate('window.__lockTest.authCalls')).toBe(0);
        if (outcome === 'read failure') return;
        await page.evaluate('window.__lockTest.lock()');
      }
      await page.getByRole('dialog', { name: 'Polaris is locked' }).waitFor();
      await page.locator('#lock-pw').fill('open');
      await page.locator('#lock-pw').press('Enter');
      await overlay.waitFor({ state: 'detached' });
      expect(await page.locator('.shell').getAttribute('inert')).toBeNull();
    } finally {
      await page.close();
    }
  }, 15_000);

  it('hides mounted drafts, blocks late dialogs, ignores escape/backdrop and restores draft/focus', async () => {
    const page = await browser.newPage();
    await page.goto(origin + '/__privacy');
    await page.locator('#original-draft').fill('keep this private');
    await page.evaluate('window.__lockTest.add()');
    const top = page.locator('dialog[aria-labelledby="late-title"]');
    await expect.poll(() => page.evaluate('document.activeElement.id')).toBe('late-draft');
    await page.keyboard.press('Tab');
    expect(await top.locator('.csel-trigger').evaluate((el) => el === document.activeElement)).toBe(true);
    await page.keyboard.press('Tab');
    expect(await top.locator('.dlg-x').evaluate((el) => el === document.activeElement)).toBe(true);
    await page.keyboard.press('Escape');
    await expect.poll(() => page.evaluate('document.activeElement.id')).toBe('original-draft');
    await page.evaluate('window.__lockTest.lock()');
    await page.locator('#lock-pw').waitFor();
    expect(await page.locator('#original-draft').isVisible()).toBe(false);
    await expect.poll(() => page.evaluate('document.activeElement.id')).toBe('lock-pw');
    await page.keyboard.press('Escape');
    await page.mouse.click(4, 4);
    expect(await page.locator('#lock-overlay').isVisible()).toBe(true);
    await page.evaluate('window.__lockTest.add()');
    expect(await page.locator('#late-draft').isVisible()).toBe(false);
    expect(await page.evaluate('window.__lockTest.layers()')).toEqual(['lock-overlay']);
    await page.evaluate('window.__lockTest.remove("late")');
    await page.locator('#lock-pw').fill('wrong');
    await page.locator('#lock-submit').click();
    await expect.poll(() => page.evaluate('document.activeElement.id')).toBe('lock-pw');
    expect(await page.locator('#lock-pw').inputValue()).toBe('');
    await page.locator('#lock-pw').fill('open');
    await page.locator('#lock-pw').press('Enter');
    await page.locator('#original-draft').waitFor({ state: 'visible' });
    expect(await page.locator('#original-draft').inputValue()).toBe('keep this private');
    await expect.poll(() => page.evaluate('document.activeElement.id')).toBe('original-draft');
    await page.evaluate('window.__lockTest.lock(); window.__lockTest.remove("original"); window.__lockTest.add()');
    expect(await page.locator('#late-draft').isVisible()).toBe(false);
    await page.locator('#lock-pw').fill('open');
    await page.locator('#lock-pw').press('Enter');
    await page.locator('#late-draft').waitFor({ state: 'visible' });
    expect(await page.locator('#original-draft').count()).toBe(0);
    await page.close();
  });

  it.each([true, false])('wraps Tab from the top dialog’s portalled toast (retry: %s)', async (retry) => {
    const page = await browser.newPage();
    try {
      await page.goto(origin + '/__privacy');
      const dialog = page.locator('dialog[aria-labelledby="original-title"]');
      const close = dialog.locator('.dlg-x');
      const trigger = dialog.locator('.csel-trigger');
      const toastClose = dialog.getByRole('button', { name: 'Dismiss fixture toast' });
      const toastLast = retry ? dialog.getByRole('button', { name: 'Retry fixture action' }) : toastClose;
      await trigger.press('Enter');
      await page.evaluate(`window.__lockTest.showToast(${retry})`);
      await toastLast.waitFor();
      await page.keyboard.press('Tab');
      expect(await dialog.locator('.csel-menu').count()).toBe(0);
      expect(await toastClose.evaluate((el) => el === document.activeElement)).toBe(true);
      if (retry) await page.keyboard.press('Tab');
      expect(await toastLast.evaluate((el) => el === document.activeElement)).toBe(true);
      await page.keyboard.press('Tab');
      expect(await close.evaluate((el) => el === document.activeElement)).toBe(true);
      await page.keyboard.press('Shift+Tab');
      expect(await toastLast.evaluate((el) => el === document.activeElement)).toBe(true);
      await page.keyboard.press('Enter');
      await toastClose.waitFor({ state: 'detached' });
      expect(await page.evaluate('window.__lockTest.retries')).toBe(retry ? 1 : 0);
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'detached' });
    } finally {
      await page.close();
    }
  });

  it.each(['Escape', 'Cancel'] as const)('returns focus and drops the settings password challenge after %s', async (exit) => {
    const page = await browser.newPage({ viewport: { width: 980, height: 760 } });
    try {
      await page.goto(origin + '/__privacy?mode=settings-password');
      const owner = page.locator('.set-row').filter({ hasText: 'Auto Privacy Lock' }).getByRole('switch');
      const field = page.getByLabel('Current password', { exact: true });
      await owner.waitFor();
      await expect.poll(() => owner.isEnabled()).toBe(true);
      const ownerId = await owner.getAttribute('id');
      expect(ownerId).toBeTruthy();
      await owner.press('Space');
      await field.waitFor();
      expect(await field.evaluate((el) => el === document.activeElement)).toBe(true);
      await field.fill('synthetic password');
      if (exit === 'Escape') await page.keyboard.press('Escape');
      else await page.getByRole('button', { name: 'Cancel', exact: true }).click();
      await owner.waitFor();
      expect(await owner.getAttribute('id')).toBe(ownerId);
      expect(await owner.getAttribute('aria-checked')).toBe('false');
      expect(await owner.evaluate((el) => el === document.activeElement)).toBe(true);
      expect(await field.count()).toBe(0);
      await page.keyboard.press('Space');
      await field.waitFor();
      expect(await field.inputValue()).toBe('');
      expect(await page.evaluate('window.__lockTest.settingsWrites')).toBe(0);
    } finally {
      await page.close();
    }
  });

  it('system form: opaque, auto-prompts once per lock, and a still-unavailable fallback says so', async () => {
    const page = await browser.newPage();
    await page.goto(origin + '/__privacy?mode=system');
    await page.locator('#background').waitFor();
    await page.evaluate('window.__lockTest.lock()');
    await page.locator('#lock-submit').waitFor();
    expect(await page.locator('#lock-overlay').evaluate((el) => getComputedStyle(el).backdropFilter)).toBe('none');
    await expect.poll(() => page.evaluate('window.__lockTest.authCalls')).toBe(1);
    await expect.poll(() => page.evaluate('document.activeElement.id')).toBe('lock-submit');
    await page.evaluate('window.dispatchEvent(new Event("focus"))');
    await page.waitForTimeout(100);
    expect(await page.evaluate('window.__lockTest.authCalls')).toBe(1);
    await page.keyboard.press('Enter');
    await expect.poll(() => page.evaluate('window.__lockTest.authCalls')).toBe(2);
    expect(await page.locator('#lock-err').textContent()).toBe('');
    await page.goto(origin + '/__privacy');
    await page.locator('#background').waitFor();
    await page.evaluate('window.__lockTest.authCode = "PRIVACY_SYSTEM_AUTH_UNAVAILABLE"; window.__lockTest.lock()');
    await page.locator('#lock-pw').waitFor();
    await page.locator('#lock-overlay .btn.ghost').click();
    await page.locator('#lock-pw').waitFor();
    expect(await page.evaluate('window.__lockTest.authCalls')).toBe(1);
    expect(await page.locator('#lock-err').textContent()).not.toBe('');
    await page.close();
  });

  it.each(['standalone', 'modal'])('Escape dismisses only the open Csel in %s context', async (mode) => {
    const page = await browser.newPage();
    await page.goto(origin + '/__privacy?mode=' + mode);
    const trigger = page.locator('.csel-trigger');
    await trigger.press('Enter');
    expect(await page.locator('.csel-menu').isVisible()).toBe(true);
    if (mode === 'modal') {
      const draft = page.locator('#original-draft');
      // Editing a long sibling input can deliver its scroll after the selector opens.
      const scrollLeft = await draft.evaluate((input: HTMLInputElement) => new Promise<number>((resolve) => {
        input.addEventListener('scroll', () => resolve(input.scrollLeft), { once: true });
        input.value = 'long draft '.repeat(100);
        input.scrollLeft = input.scrollWidth;
      }));
      expect(scrollLeft).toBeGreaterThan(0);
      expect(await page.locator('.csel-menu').isVisible()).toBe(true);
    }
    await page.keyboard.press('Escape');
    expect(await page.locator('.csel-menu').count()).toBe(0);
    expect(await trigger.evaluate((button) => button === document.activeElement)).toBe(true);
    if (mode === 'modal') {
      // Repeat in the same dialog. A native cancel event may cease to be cancelable.
      for (let i = 0; i < 3; i++) {
        await trigger.press('Enter');
        await page.keyboard.press('Escape');
        expect(await page.locator('.csel-menu').count()).toBe(0);
        expect(await page.locator('dialog[open] #original-draft').isVisible()).toBe(true);
      }
      await trigger.press('Enter');
      await page.mouse.click(1, 1);
      expect(await page.locator('.csel-menu').count()).toBe(0);
      expect(await page.locator('dialog[open] #original-draft').inputValue({ timeout: 2000 })).toBe('long draft '.repeat(100));
      await trigger.press('Enter');
      await page.keyboard.press('Tab');
      expect(await page.locator('.csel-menu').count()).toBe(0);
      expect(await page.locator('dialog .dlg-x').evaluate((button) => button === document.activeElement)).toBe(true);
      await page.keyboard.press('Escape');
      expect(await page.locator('#original-draft').count()).toBe(0);
    } else {
      await page.locator('.csel-trigger').click();
      await page.keyboard.press('Tab');
      expect(await page.locator('.csel-menu').count()).toBe(0);
    }
    await page.close();
  });

  it('Escape dismisses only the open Csel from its focused group header', async () => {
    const page = await browser.newPage();
    try {
      await page.goto(origin + '/__privacy?mode=standalone-grouped');
      const trigger = page.locator('.csel-trigger');
      await trigger.press('Enter');
      const group = page.getByRole('button', { name: /Second group/ });
      await group.click();
      expect(await group.evaluate((button) => button === document.activeElement)).toBe(true);
      await page.keyboard.press('Enter');
      expect(await group.getAttribute('aria-expanded')).toBe('false');
      await page.keyboard.press('Escape');
      expect(await page.locator('.csel-menu').count()).toBe(0);
      expect(await trigger.evaluate((button) => button === document.activeElement)).toBe(true);
    } finally {
      await page.close();
    }
  });
});
