import { createInstance } from 'i18next';
import { describe, expect, it } from 'vitest';
import en from './locales/en-US.json';
import fa from './locales/fa.json';
import ru from './locales/ru.json';
import zhCN from './locales/zh-CN.json';
import zhTW from './locales/zh-TW.json';

describe('the desktop resource update explanation', () => {
  it.each([
    ['en-US', en], ['fa', fa], ['ru', ru], ['zh-CN', zhCN], ['zh-TW', zhTW],
  ] as const)('formats the configured interval in %s', async (language, translation) => {
    const i18n = createInstance();
    await i18n.init({ lng: language, resources: { [language]: { translation } } });
    for (const hours of [6, 24]) {
      const message = i18n.t('resources.autoUpdateInfoActive', { hours });
      expect(message).toContain(new Intl.NumberFormat(language).format(hours));
      expect(message).not.toContain(new Intl.NumberFormat(language).format(12));
      expect(message).not.toContain('{{');
    }
  });
});
