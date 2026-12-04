import { expect, it } from 'vitest';
import { readFileSync } from 'node:fs';

it.each(['en-US', 'zh-CN', 'zh-TW', 'ru', 'fa'])('explicit migration confirmation is localized in %s', locale => {
  const { helper } = JSON.parse(readFileSync(new URL(`../i18n/locales/${locale}.json`, import.meta.url), 'utf8'));
  for (const key of ['stopAndUpgradeAction', 'stopAndUpgradeTitle', 'stopAndUpgradeWarning', 'stopAndUpgradeConfirm', 'linuxStopAndUpgradeTitle', 'linuxStopAndUpgradeWarning', 'linuxForwardOnlyRecovery']) {
    expect(helper[key]).toEqual(expect.any(String));
    expect(helper[key].trim().length).toBeGreaterThan(0);
  }
  expect(helper.stopAndUpgradeTitle).toContain('com.polaris.helper');
  expect(helper.stopAndUpgradeWarning).toContain('com.polaris.helper');
});
