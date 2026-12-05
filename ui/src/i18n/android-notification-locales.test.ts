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
});
