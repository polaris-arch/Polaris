import path from 'node:path';
import type { Browser } from '@playwright/test';
import { describe, expect, it } from 'vitest';
import { setupViteBrowser } from '@/test/vite-browser.test-support';
import enUS from '@/i18n/locales/en-US.json';
import zhCN from '@/i18n/locales/zh-CN.json';

const root = path.resolve(import.meta.dirname, '../../..');
const backupName = `fixture-${'ab'.repeat(48)}.polaris-backup`;
const backupPath = `/tmp/${backupName}`;
const providerUri = 'content://com.android.providers.downloads.documents/document/82?source=picker';
const meshOwner = `owner-${'pk'.repeat(35)}`;
const entry = `
import React, { useMemo, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { BackupPage } from '/src/mobile/settings/BackupPage';
import { createCommit, WriteErrorsContext } from '/src/mobile/settings/write-feedback';
import { MobileFormHost } from '/src/mobile/forms/MobileFormHost';
import { MobileToaster } from '/src/mobile/MobileToaster';
import { api } from '/src/ipc/api-client';
import zhCN from '/src/i18n/locales/zh-CN.json';
import i18n, { i18nReady, syncLanguageChoice } from '/src/i18n';
import '/src/styles/tokens.resolved.css';
import '/src/mobile/theme.css';
import '/src/mobile/mobile.css';
import '/src/mobile/forms/forms.css';
import '/src/mobile/settings/settings.css';
import '/src/mobile/redesign.css';
await i18nReady;
i18n.addResourceBundle('zh-CN', 'translation', zhCN, true, true);
await i18n.changeLanguage('zh-CN');
const control = window.__backupRestoreTest = {
  calls: [], result: { success: true }, exportCalls: [], exportResult: { success: true },
  pickedFile: { filePath: ${JSON.stringify(backupPath)}, ruleChanges: { adjusted: 1, skipped: 2 } },
  changeLanguage: syncLanguageChoice,
};
api.systemBackup.getStatus = async () => false;
api.backup.export = async (categories) => {
  control.exportCalls.push(categories);
  return control.exportResult;
};
api.backup.importPick = async () => ({ canceled: false, previewDigest: 'preview-digest',
  available: ['manualNodes', 'subscriptions', 'meshRouting'], counts: { manualNodes: 2, subscriptions: 3 },
  blockedCategories: ['meshRouting'], meshRoutingOwnerServerIds: [${JSON.stringify(meshOwner)}], ...control.pickedFile });
api.backup.importApply = async (filePath, categories, previewDigest) => {
  control.calls.push({ filePath, categories, previewDigest });
  return control.result;
};
function App() {
  const [errors, setErrors] = useState({});
  const commit = useMemo(() => createCommit(setErrors, i18n.t), []);
  return <main className="mobile-root"><WriteErrorsContext.Provider value={errors}>
    <BackupPage commit={commit} />
  </WriteErrorsContext.Provider><MobileFormHost /><div className="m-dock"><MobileToaster /></div></main>;
}
createRoot(document.getElementById('root')).render(<App />);
`;

let browser: Browser;
let origin: string;

describe.runIf(process.env.POLARIS_BROWSER_TESTS === '1')('mobile backup feedback and restore confirmation', () => {
  setupViteBrowser('polaris-backup-restore-vite-', root, {
    name: 'backup-restore-fixture',
    resolveId(id) { if (id === '/backup-restore-fixture.tsx') return id; },
    load(id) { if (id === '/backup-restore-fixture.tsx') return entry; },
    configureServer(vite) { vite.middlewares.use('/__backup-restore', async (_req, res) => {
      const html = await vite.transformIndexHtml('/__backup-restore',
        '<html lang="zh-CN"><meta name="viewport" content="width=device-width,initial-scale=1"><div id="root"></div><script type="module" src="/backup-restore-fixture.tsx"></script></html>');
      res.setHeader('Content-Type', 'text/html'); res.end(html);
    }); },
  }, (readyBrowser, readyOrigin) => {
    browser = readyBrowser;
    origin = readyOrigin;
  });

  it('localizes a stable backup error without showing the backend diagnostic', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 740 } });
    try {
      await page.goto(origin + '/__backup-restore');
      const button = page.getByRole('button', { name: '导出所选' });
      await button.waitFor();
      await page.evaluate(() => {
        (window as any).__backupRestoreTest.exportResult = {
          success: false, errorCode: 'writeFailed', message: 'private filesystem path',
        };
      });
      await button.click();
      const failure = page.locator('[data-write-error="backup-actions"]');
      await failure.waitFor();
      expect(await failure.textContent()).toBe('无法写入备份文件');
    } finally { await page.close(); }
  });

  it('shows export success briefly at the bottom and stays silent when the system picker is canceled', async () => {
    const page = await browser.newPage({ viewport: { width: 920, height: 740 } });
    try {
      await page.goto(origin + '/__backup-restore');
      const categories = page.locator('.m-backup-categories > [data-setting]');
      await categories.first().waitFor();
      const tops = () => categories.evaluateAll(rows => rows.slice(0, 2).map(row => row.getBoundingClientRect().top));
      const wide = await tops();
      expect(wide[0]).toBe(wide[1]);
      await page.setViewportSize({ width: 320, height: 740 });
      const narrow = await tops();
      expect(narrow[0]).toBeLessThan(narrow[1]);
      const exportButton = page.getByRole('button', { name: '导出所选' });
      await exportButton.click();
      const success = page.locator('.m-dock .m-toast-ok').getByText('备份已导出');
      await success.waitFor();
      // The export safety hint is static while sensitive categories remain selected.
      expect(await page.locator('[data-backup-sensitive-warning]').innerText()).toBe(zhCN.settings.backup.sensitiveExportHint);
      expect(await page.evaluate(() => (window as any).__backupRestoreTest.exportCalls)).toHaveLength(1);
      await success.waitFor({ state: 'detached', timeout: 6_000 });

      await page.evaluate(() => { (window as any).__backupRestoreTest.exportResult = { success: false, errorCode: 'cancelled' }; });
      await exportButton.click();
      await page.waitForFunction(() => (window as any).__backupRestoreTest.exportCalls.length === 2 &&
        !document.querySelector('[data-setting="backup-actions"] button')?.hasAttribute('disabled'));
      expect(await page.locator('.m-toast').count()).toBe(0);
      expect(await page.locator('[data-write-error="backup-actions"]').count()).toBe(0);
      // The export safety hint is static while sensitive categories remain selected.
      expect(await page.locator('[data-backup-sensitive-warning]').innerText()).toBe(zhCN.settings.backup.sensitiveExportHint);

      await page.evaluate(() => { (window as any).__backupRestoreTest.exportResult = { success: false, errorCode: 'writeFailed' }; });
      await exportButton.click();
      await page.locator('[data-write-error="backup-actions"]').waitFor();
      expect(await page.locator('.m-toast').count()).toBe(0);
    } finally { await page.close(); }
  }, 45_000);

  it('requires confirmation, preserves preview on cancel/failure, rejects stale scope, then reports success', async () => {
    const page = await browser.newPage({ viewport: { width: 320, height: 740 } });
    try {
      await page.goto(origin + '/__backup-restore');
      await page.getByRole('button', { name: '导入…' }).click();
      await page.getByText('预览已从 1 条规则中移除本机不支持的条件，跳过 2 条不兼容规则。', { exact: false }).waitFor();
      const previewValues = [
        page.locator('[data-setting="backup-import-file"]').getByText(`文件：${backupName}`, { exact: true }),
        page.locator('[data-hint="backup-import-meshRouting"]').filter({ hasText: meshOwner }),
      ];
      for (const value of previewValues) {
        expect(await value.evaluate((element) => {
          const text = document.createRange();
          text.selectNodeContents(element);
          const row = element.closest('[data-setting]')!.getBoundingClientRect();
          const lines = Array.from(text.getClientRects());
          return lines.length > 1 && lines.every((rect) => rect.left >= row.left && rect.right <= row.right);
        })).toBe(true);
      }
      const restore = page.locator('[data-setting="backup-import-actions"]').getByRole('button', { name: '恢复所选' });
      await restore.evaluate((button: HTMLButtonElement) => { button.click(); button.click(); });
      const dialog = page.getByRole('dialog', { name: '确认恢复所选类别？' });
      await dialog.waitFor();
      expect(await page.getByRole('dialog').count()).toBe(1);
      expect(await dialog.innerText()).toContain(zhCN.backupImport.replaceWarn);
      expect(await dialog.innerText()).toContain('空类别会跳过');
      expect(await dialog.innerText()).toContain('恢复后无法撤销');
      expect(await dialog.innerText()).toContain('所选类别：手动节点 · 订阅（含展开节点）。');
      expect(await page.evaluate(() => (window as any).__backupRestoreTest.calls)).toEqual([]);
      await page.evaluate(() => (window as any).__backupRestoreTest.changeLanguage('en-US'));
      const englishDialog = page.getByRole('dialog', { name: enUS.backupImport.confirmTitle });
      await englishDialog.getByRole('button', { name: enUS.backupImport.restoreSelected }).waitFor();
      expect(await englishDialog.getByRole('button', { name: enUS.common.cancel }).isVisible()).toBe(true);
      expect(await englishDialog.innerText()).toContain(enUS.backupImport.replaceWarn);
      expect(await englishDialog.innerText()).toContain('Manual Nodes');
      expect(await englishDialog.innerText()).not.toContain('手动节点');
      await page.evaluate(() => (window as any).__backupRestoreTest.changeLanguage('zh-CN'));
      await dialog.getByRole('button', { name: '取消' }).click();
      await dialog.waitFor({ state: 'detached' });
      expect(await restore.isVisible()).toBe(true);

      await restore.click();
      await dialog.waitFor();
      await page.locator('[data-setting="backup-import-subscriptions"] [role="switch"]').evaluate((input: HTMLButtonElement) => input.click());
      await dialog.getByRole('button', { name: '恢复所选' }).click();
      await dialog.waitFor({ state: 'detached' });
      expect(await page.evaluate(() => (window as any).__backupRestoreTest.calls)).toEqual([]);

      await page.evaluate(() => { (window as any).__backupRestoreTest.result = { success: false, errorCode: 'saveFailed' }; });
      await restore.click();
      await dialog.getByRole('button', { name: '恢复所选' }).click();
      await page.locator('[data-write-error="backup-import-actions"]').waitFor();
      expect(await restore.isVisible()).toBe(true);
      expect(await page.locator('.m-toast-ok').count()).toBe(0);
      expect(await page.evaluate(() => (window as any).__backupRestoreTest.calls)).toEqual([
        { filePath: backupPath, categories: ['manualNodes'], previewDigest: 'preview-digest' },
      ]);

      await page.evaluate(() => { (window as any).__backupRestoreTest.result = { success: true, unavailableInterfaceBindings: 2 }; });
      await restore.click();
      await dialog.getByRole('button', { name: '恢复所选' }).click();
      await page.locator('.m-toast-ok').getByText('已恢复备份；其中 2 处本机不存在的网卡绑定已改为自动或继承', { exact: true }).waitFor();
      expect(await restore.count()).toBe(0);
      // The export safety hint is static while sensitive categories remain selected.
      expect(await page.locator('[data-backup-sensitive-warning]').innerText()).toBe(zhCN.settings.backup.sensitiveExportHint);
      expect(await page.evaluate(() => (window as any).__backupRestoreTest.calls)).toHaveLength(2);
    } finally { await page.close(); }
  }, 45_000);

  it('can restore a standalone profile without replacing DNS servers', async () => {
    const page = await browser.newPage({ viewport: { width: 390, height: 740 } });
    try {
      await page.goto(origin + '/__backup-restore');
      const pick = page.getByRole('button', { name: '导入…' });
      await pick.waitFor();
      await page.evaluate(() => Object.assign((window as any).__backupRestoreTest.pickedFile, {
        available: ['dnsRules', 'dnsResources'], counts: { dnsRules: 1, dnsResources: 3 },
        standaloneTables: { dnsRules: ['networkProfiles'] },
      }));
      await pick.click();
      const profile = page.locator('[data-setting="backup-import-dnsRules"]');
      await profile.getByText('网络场景', { exact: true }).waitFor();
      expect(await page.locator('body').innerText()).toContain(zhCN.backupImport.mixedWarn.replace('{{categories}}', '网络场景'));
      await page.locator('[data-setting="backup-import-dnsResources"] [role="switch"]').click();
      expect(await profile.locator('[role="switch"]').getAttribute('aria-checked')).toBe('true');
      await page.locator('[data-setting="backup-import-actions"]').getByRole('button', { name: '恢复所选' }).click();
      const dialog = page.getByRole('dialog');
      expect(await dialog.innerText()).toContain(zhCN.backupImport.mergeWarn);
      expect(await dialog.innerText()).toContain('所选类别：网络场景。');
      await dialog.getByRole('button', { name: '恢复所选' }).click();
      await page.waitForFunction(() => (window as any).__backupRestoreTest.calls.length === 1);
      expect(await page.evaluate(() => (window as any).__backupRestoreTest.calls[0].categories)).toEqual(['dnsRules']);
    } finally { await page.close(); }
  }, 45_000);

  it.each([
    ['家庭备份.polaris-backup', '文件：家庭备份.polaris-backup'],
    [undefined, '已选备份文件'],
  ])('never uses the content URI as preview text (provider name %j)', async (displayName, label) => {
    const page = await browser.newPage({ viewport: { width: 390, height: 740 } });
    try {
      await page.goto(origin + '/__backup-restore');
      const pick = page.getByRole('button', { name: '导入…' });
      await pick.waitFor();
      await page.evaluate((picked) => { (window as any).__backupRestoreTest.pickedFile = picked; },
        { filePath: providerUri, displayName });
      await pick.click();
      const fileRow = page.locator('[data-setting="backup-import-file"]');
      await fileRow.getByText(label, { exact: true }).waitFor();
      expect(await fileRow.innerText()).not.toMatch(/82|content:\/\//);
      await page.locator('[data-setting="backup-import-actions"]').getByRole('button', { name: '恢复所选' }).click();
      await page.getByRole('dialog').getByRole('button', { name: '恢复所选' }).click();
      await page.waitForFunction(() => (window as any).__backupRestoreTest.calls.length === 1);
      expect(await page.evaluate(() => (window as any).__backupRestoreTest.calls[0].filePath)).toBe(providerUri);
    } finally { await page.close(); }
  });
});
