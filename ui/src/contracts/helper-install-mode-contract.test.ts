import { expect, it } from 'vitest';
import { readFileSync } from 'node:fs';

it.each([
  ['en-US', 'Polaris Privileged Helper'],
  ['zh-CN', 'Polaris 提权助手'],
  ['zh-TW', 'Polaris 提權助手'],
  ['ru', 'Привилегированный помощник Polaris'],
  ['fa', 'دستیار دارای دسترسی ویژهٔ Polaris'],
])('explicit migration confirmation uses the localized product name in %s', (locale, productName) => {
  const { helper } = JSON.parse(readFileSync(new URL(`../i18n/locales/${locale}.json`, import.meta.url), 'utf8'));
  for (const key of ['stopAndUpgradeAction', 'stopAndUpgradeTitle', 'stopAndUpgradeWarning', 'stopAndUpgradeConfirm', 'linuxStopAndUpgradeTitle', 'linuxStopAndUpgradeWarning', 'linuxForwardOnlyRecovery']) {
    expect(helper[key]).toEqual(expect.any(String));
    expect(helper[key].trim().length).toBeGreaterThan(0);
  }
  expect(helper.title).toBe(productName);
  for (const key of ['stopAndUpgradeTitle', 'stopAndUpgradeWarning', 'linuxStopAndUpgradeTitle', 'linuxStopAndUpgradeWarning']) {
    expect(helper[key]).toContain(productName);
  }
});
