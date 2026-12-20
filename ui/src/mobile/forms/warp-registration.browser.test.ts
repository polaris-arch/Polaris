import { readFileSync, mkdirSync } from 'node:fs';
import path from 'node:path';
import { chromium, type Browser } from '@playwright/test';
import { createServer, type ViteDevServer } from 'vite';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

// A real Chromium mount exercises React state, native fieldset disabling and the form's API wiring.
// Only synthetic credentials and local API replacements are used; no backend or Cloudflare request.
const registered = JSON.parse(readFileSync(new URL('../../../../crates/mesh/src/warp/tests/registration-draft.json', import.meta.url), 'utf8'));
const existing = JSON.parse(readFileSync(new URL('../../../../crates/mesh/src/warp/tests/registration-server.json', import.meta.url), 'utf8'));
const root = path.resolve(import.meta.dirname, '../../..');
type RemovalFixture = {
  __warpTest: {
    top: () => { kind: string; edit?: boolean; payload: { onConfirm: () => void } } | undefined;
    cancel: () => void;
    drafts: () => string[];
    writes: unknown[][];
    toasts: string[];
    release: () => void;
    diskCount: () => number;
    completedSaves: () => number;
    openEditor: (edit: boolean) => void;
    revertDraft: () => void;
    saveDraft: () => Promise<void>;
    registers: number;
  };
};
const entry = `
import React from 'react';
import { createRoot } from 'react-dom/client';
import { mockIPC } from '@tauri-apps/api/mocks';
import { WarpDialog } from '/src/components/dialogs/WarpDialog';
import { useDialogStore } from '/src/components/dialogs/dialog-store';
import { useNodeDeletion } from '/src/components/screens/nodes/use-node-deletion';
import { WarpPanel } from '/src/mobile/forms/WarpPanel';
import { useMobileFormStore } from '/src/mobile/forms/form-store';
import { useAppStore } from '/src/store/app-store';
import { useStagedConfigStore } from '/src/store/staged-config-store';
import { configBaseVersion } from '/src/lib/staged-config';
import { setToastImpl } from '/src/lib/error-handler';
import { api } from '/src/ipc';
import { systemApi } from '/src/ipc/api-client';
import { i18nReady } from '/src/i18n';
import '/src/styles/index.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/redesign.css';
await i18nReady;
const params = new URLSearchParams(location.search);
const desktop = params.get('surface') === 'desktop';
const test = window.__warpTest = { mode: params.get('mode'), registers: 0, adds: 0, refreshes: 0, ids: [], nodes: [], release: undefined, writes: [], toasts: [], deregisters: [] };
systemApi.listNetworkInterfaces = async () => [];
api.server.registerWarp = async () => { test.registers++; return ${JSON.stringify(registered)}; };
api.server.deregisterWarp = async (deviceId, token) => { test.deregisters.push([deviceId, token]); };
api.server.add = async (server) => {
  test.adds++; test.ids.push(server.id); test.nodes = [server];
  if (test.mode === 'save-pending') await new Promise(resolve => { test.release = resolve; });
  if (test.mode === 'save-reject' && test.adds === 1) throw new Error('synthetic response lost');
};
const root = createRoot(document.getElementById('root'));
if (test.mode?.startsWith('edit-') || test.mode?.startsWith('remove-')) {
  const removing = test.mode.startsWith('remove-');
  let disk = { servers: [${JSON.stringify(existing)}], subscriptions: [] };
  const addNode = api.server.add;
  api.server.add = async (node) => {
    await addNode(node);
    disk = { ...disk, servers: [node] };
  };
  mockIPC(async (command, args) => {
    if (command === 'config_get') return { success: true, data: structuredClone(disk) };
    if (command === 'app_take_clean_exit_flag') return { success: true, data: false };
    if (command === 'config_set_staged_pending') return { success: true };
    if (command === 'config_save') {
      if (args.baseVersion !== configBaseVersion(disk) ||
          (args.hotOnly !== true && test.mode !== 'remove-manual')) {
        throw new Error('Expected versioned automatic config_save');
      }
      test.writes.push(removing ? [command, args.config.servers.length] : [command, args.config.servers[0].id, args.config.servers[0].name]);
      if (test.mode.endsWith('-refused')) return { success: true, data: { status: 'rejected' } };
      if (args.hotOnly && ['edit-manual', 'remove-manual', 'remove-manual-revert'].includes(test.mode)) {
        return { success: true, data: { status: 'needsManual' } };
      }
      if (test.mode === 'remove-late-close') await new Promise(resolve => { test.release = resolve; });
      disk = structuredClone(args.config);
      return { success: true, data: { status: 'saved', savedOffline: true, version: configBaseVersion(disk), config: structuredClone(disk) } };
    }
    throw new Error('Unexpected IPC: ' + command);
  }, { shouldMockEvents: true });
  api.server.applyWarpLicense = async (id, license) => {
    test.writes.push(['license', id, license]);
    return { ok: true, warpPlus: true };
  };
  api.server.update = async (node) => {
    test.writes.push(['update', node.id, node.name]);
    if (test.mode === 'edit-license-save-refused') throw new Error('synthetic local save rejected');
    disk = { ...disk, servers: [node] };
  };
  setToastImpl({
    success: () => test.toasts.push('success'),
    error: () => test.toasts.push('error'),
  });
  await useAppStore.getState().loadConfig();
  useAppStore.getState().setPrivacyMode(false);
  if (test.mode === 'edit-direct') {
    useAppStore.setState({ proxyStatus: { running: true, mainGeneration: 1, startTime: 1 } });
  }
  useStagedConfigStore.setState({ enabled: test.mode !== 'edit-direct' });
  const store = desktop ? useDialogStore : useMobileFormStore;
  const Panel = desktop ? WarpDialog : WarpPanel;
  const instanceId = store.getState().open({ kind: 'warp', edit: true });
  test.isOpen = () => store.getState().hasInstance(instanceId);
  test.drafts = () => useStagedConfigStore.getState().entries.map(entry => entry.id);
  test.top = () => store.getState().stack.at(-1);
  test.cancel = () => desktop ? store.getState().close() : store.getState().closeInstance(test.top().instanceId);
  test.openEditor = (edit) => {
    const id = store.getState().open({ kind: 'warp', edit });
    root.render(<main className={desktop ? undefined : 'mobile-root'}><Panel key={id} instanceId={id} edit={edit} /></main>);
  };
  test.saveDraft = async () => {
    await useStagedConfigStore.getState().save(false);
    await useAppStore.getState().loadConfig(true);
  };
  test.revertDraft = () => useStagedConfigStore.getState().revert('server:synthetic-warp-node');
  test.diskCount = () => disk.servers.length;
  test.diskName = () => disk.servers[0]?.name;
  test.completedSaves = () => useStagedConfigStore.getState().completedSaveRevision;
  const DesktopRemoval = () => {
    const { removeWarpNode } = useNodeDeletion({
      diskServers: disk.servers, stagedOnly: new Set(), stagedDeleted: new Set(), stagedEntries: [],
      nodeDeletePolicy: { all: 'staged' },
      revertStaged: useStagedConfigStore.getState().revert,
      submitServerDeletions: ([node]) => useStagedConfigStore.getState().submit({
        id: 'server:' + node.id, kind: 'server', label: node.name, entityPath: ['servers', node.id], nextValue: null,
      }),
      t: key => key, openDialog: store.getState().open,
    });
    return <button onClick={() => removeWarpNode(disk.servers[0], {
      title: '确认重新注册', message: '删除现有设备', okToast: '删除成功',
      afterDelete: () => store.getState().open({ kind: 'warp', edit: false }),
    })}>重新注册</button>;
  };
  root.render(<main className={desktop ? undefined : 'mobile-root'}>{desktop && removing
    ? <DesktopRemoval /> : <Panel instanceId={instanceId} edit />}</main>);
} else {
  api.config.get = async () => ({
    servers: test.mode === 'slot-occupied' ? [${JSON.stringify(existing)}] : test.nodes, subscriptions: [],
  });
  useAppStore.setState({ privacyMode: false, servers: [], config: { servers: [], subscriptions: [] }, loadConfig: async () => {
    test.refreshes++;
    if (test.mode === 'refresh-reject' && test.refreshes === 1) throw new Error('synthetic refresh failed');
    if (test.mode === 'readback-missing' && test.refreshes === 1) return;
    useAppStore.setState({ servers: test.nodes });
  }});
  const store = desktop ? useDialogStore : useMobileFormStore;
  const Panel = desktop ? WarpDialog : WarpPanel;
  const instanceId = store.getState().open({ kind: 'warp' });
  setToastImpl({ error: (message) => test.toasts.push(message) });
  test.openForms = () => useMobileFormStore.getState().stack.map(form => form.kind);
  test.confirm = () => useMobileFormStore.getState().stack.at(-1).payload.onConfirm();
  root.render(<main className={desktop ? undefined : 'mobile-root'}><Panel instanceId={instanceId} /></main>);
}
`;

let server: ViteDevServer;
let browser: Browser;
let origin: string;
describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('WARP forms', () => {
beforeAll(async () => {
  server = await createServer({ root, server: { host: '127.0.0.1', port: 0, strictPort: false }, plugins: [{
    name: 'warp-registration-browser-fixture',
    resolveId(id) { if (id === '/warp-registration-fixture.tsx') return id; },
    load(id) { if (id === '/warp-registration-fixture.tsx') return entry; },
    configureServer(vite) { vite.middlewares.use('/__warp', async (_req, res) => {
      const html = await vite.transformIndexHtml('/__warp', '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/warp-registration-fixture.tsx"></script></html>');
      res.setHeader('Content-Type', 'text/html'); res.end(html);
    }); },
  }] });
  await server.listen();
  const address = server.httpServer!.address();
  if (typeof address !== 'object' || !address) throw new Error('Vite did not bind');
  origin = `http://127.0.0.1:${address.port}`;
  browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
}, 30_000);
afterAll(async () => { await browser?.close(); await server?.close(); });

  for (const surface of ['desktop', 'mobile'] as const) {
    for (const outcome of ['automatic', 'manual', 'refused', 'direct', 'license', 'license-save-refused'] as const) {
      it(`${surface} WARP edit: ${outcome}`, async () => {
        const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: surface === 'desktop' ? 1200 : 400, height: 869 }, locale: 'zh-CN' });
        try {
          page.setDefaultTimeout(5_000);
          await page.goto(`${origin}/__warp?mode=edit-${outcome}&surface=${surface}`);
          const prefix = surface === 'desktop' ? 'warp' : 'mwarp';
          const submit = page.locator(surface === 'desktop' ? '.entry-form-dlg .btn.flow' : '.m-form-foot .primary');
          await page.locator(`#${prefix}-name`).fill('Updated WARP');
          const usesLicense = outcome.startsWith('license');
          if (usesLicense) {
            await page.getByRole('button', { name: 'WARP+', exact: true }).click();
            await page.locator(`#${prefix}-license`).fill('synthetic-license');
          }
          await submit.click();
          const licenseSaveRefused = outcome === 'license-save-refused';
          if (licenseSaveRefused && surface === 'mobile') await page.locator('.m-form-notice.err').waitFor();
          const snapshot = () => page.evaluate(() => {
            const test = (window as unknown as { __warpTest: {
              isOpen: () => boolean; drafts: () => string[]; diskName: () => string;
              writes: string[][]; toasts: string[]; registers: number; adds: number;
            } }).__warpTest;
            return { open: test.isOpen(), drafts: test.drafts(), diskName: test.diskName(), writes: test.writes,
              toasts: test.toasts, registers: test.registers, adds: test.adds };
          });
          const id = 'synthetic-warp-node';
          const isDirect = outcome === 'direct' || usesLicense;
          const failed = outcome === 'refused' || licenseSaveRefused;
          await expect.poll(snapshot).toEqual({
            open: failed,
            drafts: outcome === 'manual' ? [`server:${id}`] : [],
            diskName: failed || outcome === 'manual' ? existing.name : 'Updated WARP',
            writes: [
              ...(usesLicense ? [['license', id, 'synthetic-license']] : []),
              [isDirect ? 'update' : 'config_save', id, 'Updated WARP'],
            ],
            toasts: outcome === 'direct' ? ['success']
              : failed && !(licenseSaveRefused && surface === 'mobile') ? ['error'] : [],
            registers: 0,
            adds: 0,
          });
        } finally { await page.close(); }
      }, 30_000);
    }
    for (const outcome of ['automatic', 'manual', 'manual-revert', 'refused', 'cancel', 'late-close'] as const) {
      it(`${surface} WARP re-registration waits for deletion: ${outcome}`, async () => {
        const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 400, height: 869 }, locale: 'zh-CN' });
        try {
          await page.goto(`${origin}/__warp?mode=remove-${outcome}&surface=${surface}`);
          await page.getByRole('button', { name: '重新注册', exact: true }).click();
          const snapshot = (action?: 'confirm' | 'cancel' | 'confirm-twice') => page.evaluate((next) => {
            const test = (window as unknown as RemovalFixture).__warpTest;
            if (next === 'confirm') test.top()!.payload.onConfirm();
            if (next === 'confirm-twice') {
              const confirm = test.top()!.payload.onConfirm;
              confirm();
              confirm();
            }
            if (next === 'cancel') test.cancel();
            const top = test.top();
            return { kind: top?.kind ?? null, edit: top?.edit ?? null,
              drafts: test.drafts(), writes: test.writes, error: test.toasts.includes('error') };
          }, action);
          expect(await snapshot()).toMatchObject({ kind: 'confirm', writes: [] });
          if (outcome === 'late-close') {
            const completedSaves = () => page.evaluate(() => (window as unknown as RemovalFixture).__warpTest.completedSaves());
            const before = await completedSaves();
            await snapshot('confirm-twice');
            await expect.poll(async () => (await snapshot()).writes).toEqual([['config_save', 0]]);
            await snapshot('cancel');
            await page.evaluate(() => (window as unknown as RemovalFixture).__warpTest.release());
            await expect.poll(completedSaves).toBe(before + 1);
            const completed = await snapshot();
            expect(await page.evaluate(() => (window as unknown as RemovalFixture).__warpTest.diskCount())).toBe(0);
            expect(completed.edit).not.toBe(false);
            expect(completed.writes).toEqual([['config_save', 0]]);
            return;
          }
          await snapshot(outcome === 'cancel' ? 'cancel' : 'confirm');
          await expect.poll(() => snapshot()).toEqual({
            kind: 'warp', edit: outcome !== 'automatic',
            drafts: outcome.startsWith('manual') ? ['server:synthetic-warp-node'] : [],
            writes: outcome === 'cancel' ? [] : [['config_save', 0]],
            error: outcome === 'refused',
          });
          if (outcome.startsWith('manual')) {
            await page.evaluate(() => (window as unknown as RemovalFixture).__warpTest.openEditor(true));
            const register = page.getByRole('button', { name: '注册并接入', exact: true });
            await page.getByText('该项还没保存到配置文件', { exact: false }).waitFor();
            expect(await register.count()).toBe(0);
            if (outcome === 'manual-revert') {
              await page.evaluate(() => (window as unknown as RemovalFixture).__warpTest.revertDraft());
              await page.getByRole('button', { name: '保存', exact: true }).waitFor();
              expect(await register.count()).toBe(0);
              expect(await page.evaluate(() => (window as unknown as RemovalFixture).__warpTest.diskCount())).toBe(1);
            } else {
              await page.evaluate(async () => {
                const test = (window as unknown as RemovalFixture).__warpTest;
                await test.saveDraft();
                test.openEditor(false);
              });
              await register.click();
            }
            await expect.poll(() => page.evaluate(() => (window as unknown as RemovalFixture).__warpTest.registers))
              .toBe(outcome === 'manual' ? 1 : 0);
          }
        } finally { await page.close(); }
      }, 30_000);
    }
    it(`${surface} WARP registration click is stopped by a saved-only occupied slot`, async () => {
      const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: surface === 'desktop' ? 1200 : 400, height: 869 }, locale: 'zh-CN' });
      try {
        page.setDefaultTimeout(5_000);
        await page.goto(`${origin}/__warp?mode=slot-occupied&surface=${surface}`);
        await page.locator(surface === 'desktop' ? '.entry-form-dlg .btn.flow' : '.m-form-foot .primary').click();
        await expect.poll(() => page.evaluate(() => {
          const test = (window as unknown as RemovalFixture).__warpTest;
          return [test.toasts.length, test.registers];
        })).toEqual([1, 0]);
      } finally { await page.close(); }
    }, 30_000);
  }

  for (const mode of ['save-reject', 'refresh-reject', 'readback-missing']) {
    it(`${mode}: one registration, stable id, acknowledged saves only refresh`, async () => {
      const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 400, height: 869 }, locale: 'zh-CN' });
      try {
        await page.goto(`${origin}/__warp?mode=${mode}`);
        const submit = page.locator('.m-form-foot .primary');
        await submit.waitFor();
        await submit.click();
        await page.locator('.m-form-notice.err').waitFor();
        expect(await submit.textContent()).toBe('重试');
        expect(await page.locator('#mwarp-name').isDisabled()).toBe(true);
        expect(await page.getByRole('button', { name: 'WARP+', exact: true }).isDisabled()).toBe(true);
        expect(await page.getByText('WARP 设备已注册', { exact: true }).count()).toBe(0);
        const before = await page.evaluate(() => {
          const test = (window as unknown as { __warpTest: { registers: number; adds: number; refreshes: number; ids: string[] } }).__warpTest;
          return { registers: test.registers, adds: test.adds, refreshes: test.refreshes, ids: test.ids };
        });
        expect(before).toMatchObject({ registers: 1, adds: 1 });
        const output = path.resolve(root, '../output/playwright');
        mkdirSync(output, { recursive: true });
        await page.screenshot({ path: path.join(output, `warp-${mode}.png`) });
        await submit.click();
        await page.getByText('WARP 设备已注册', { exact: true }).waitFor();
        const after = await page.evaluate(() => {
          const test = (window as unknown as { __warpTest: { registers: number; adds: number; ids: string[] } }).__warpTest;
          return { registers: test.registers, adds: test.adds, ids: test.ids };
        });
        expect(after.registers).toBe(1);
        expect(after.adds).toBe(mode === 'save-reject' ? 2 : 1);
        expect(new Set(after.ids).size).toBe(1);
      } finally { await page.close(); }
    }, 30_000);
  }

  it('locks native and MobileSelect controls while retaining a pending registration', async () => {
    const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 400, height: 869 }, locale: 'zh-CN' });
    try {
      await page.goto(`${origin}/__warp?mode=save-pending`);
      await page.locator('.m-form-group-h').click();
      const combos = page.getByRole('combobox');
      expect(await combos.count()).toBeGreaterThan(0);
      await page.locator('.m-form-foot .primary').click();
      await page.getByText('注册结果已保留，表单已锁定。', { exact: true }).waitFor();
      for (const combo of await combos.all()) expect(await combo.isDisabled()).toBe(true);
      expect(await page.getByRole('dialog').count()).toBe(1);
      const output = path.resolve(root, '../output/playwright');
      mkdirSync(output, { recursive: true });
      await page.screenshot({ path: path.join(output, 'warp-registered-pending.png') });
      await page.evaluate(() => (window as unknown as { __warpTest: { release: () => void } }).__warpTest.release());
      await page.getByText('WARP 设备已注册', { exact: true }).waitFor();
    } finally { await page.close(); }
  }, 30_000);

  it('warns before discarding an unconfirmed save, but allows closing after a confirmed save', async () => {
    for (const mode of ['save-reject', 'refresh-reject']) {
      const page = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 400, height: 869 }, locale: 'zh-CN' });
      try {
        await page.goto(`${origin}/__warp?mode=${mode}`);
        await page.locator('.m-form-foot .primary').click();
        await page.locator('.m-form-notice.err').waitFor();
        await page.locator('.m-form-foot button').first().click();
        const forms = await page.evaluate(() => (window as unknown as { __warpTest: { openForms: () => string[] } }).__warpTest.openForms());
        expect(forms).toEqual(mode === 'save-reject' ? ['warp', 'confirm'] : []);
        if (mode === 'save-reject') {
          const deregisters = await page.evaluate(async () => {
            const test = (window as unknown as { __warpTest: { confirm: () => void; deregisters: string[][] } }).__warpTest;
            test.confirm();
            await Promise.resolve();
            return test.deregisters;
          });
          expect(deregisters).toEqual([[registered.warpDevice.deviceId, registered.warpDevice.token]]);
        }
      } finally { await page.close(); }
    }
  }, 30_000);
});
