import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const android = new URL('../../../src-tauri/gen/android/app/src/main/', import.meta.url);
const service = ['ServiceNotification.kt', 'BoxService.kt']
  .map(file => readFileSync(new URL(`java/com/polaris2/app/vpn/${file}`, android), 'utf8'))
  .join('\n');
const consumed = [...new Set(Array.from(service.matchAll(/R\.string\.(notification_\w+)/g), match => match[1]))].sort();

describe('Android foreground notification localization', () => {
  it.each(['values', 'values-b+zh+Hans', 'values-b+zh+Hant', 'values-ru', 'values-fa'])(
    'has exactly the live notification keys in %s',
    directory => {
      const xml = readFileSync(new URL(`res/${directory}/strings.xml`, android), 'utf8');
      const strings = Array.from(xml.matchAll(/<string name="(notification_\w+)">([^<]+)<\/string>/g));
      expect(consumed).toEqual(expect.arrayContaining([
        'notification_reconnect_channel', 'notification_reconnect_title', 'notification_reconnect_body',
      ]));
      expect(strings.map(match => match[1]).sort()).toEqual(consumed);
      expect(strings.every(match => match[2].trim().length > 0)).toBe(true);
    },
  );

  // 这几处缺一条译文时构建照过，界面上才看得到英文。
  it('translates every quick tile and widget string', () => {
    const strings = (directory: string) => Object.fromEntries(Array.from(
      readFileSync(new URL(`res/${directory}/strings.xml`, android), 'utf8')
        .matchAll(/<string name="(quick_\w+)">([^<]+)<\/string>/g), match => [match[1], match[2]]));
    const english = strings('values');
    expect(Object.keys(english)).not.toEqual([]);
    for (const directory of ['values-b+zh+Hans', 'values-b+zh+Hant', 'values-ru', 'values-fa']) {
      const translated = strings(directory);
      expect(Object.keys(translated), directory).toEqual(Object.keys(english));
      for (const key of Object.keys(english)) expect(translated[key], `${directory} ${key}`).not.toBe(english[key]);
    }
  });

  it.each([
    ['values', 'en-US'], ['values-b+zh+Hans', 'zh-CN'], ['values-b+zh+Hant', 'zh-TW'],
    ['values-ru', 'ru'], ['values-fa', 'fa'],
  ])('names the routing strategy in %s the way the home screen does', (directory, locale) => {
    const xml = readFileSync(new URL(`res/${directory}/strings.xml`, android), 'utf8');
    const { home } = JSON.parse(readFileSync(new URL(`./locales/${locale}.json`, import.meta.url), 'utf8'));
    expect(xml).toContain(`<string name="quick_routing_global">${home.routingGlobal}<`);
    expect(xml).toContain(`<string name="quick_routing_direct">${home.routingDirect}<`);
  });
});
