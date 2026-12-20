import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const android = new URL('../../../src-tauri/gen/android/app/src/main/', import.meta.url);
const collector = readFileSync(new URL('java/com/polaris2/app/vpn/DebugDiagnostics.kt', android), 'utf8');
const consumed = [...new Set(Array.from(collector.matchAll(/R\.string\.(android_diagnostic_\w+)/g), match => match[1]))].sort();

function resources(directory: string) {
  const xml = readFileSync(new URL(`res/${directory}/diagnostics.xml`, android), 'utf8');
  return Array.from(xml.matchAll(/<string name="(android_diagnostic_\w+)">([^<]+)<\/string>/g))
    .map(([, key, value]) => ({ key, value }));
}

const argumentsIn = (value: string) => value.match(/%\d+\$[ds]/g)?.sort() ?? [];
const english = new Map(resources('values').map(({ key, value }) => [key, value]));

describe('Android debug report copy', () => {
  it.each(['values', 'values-b+zh+Hans', 'values-b+zh+Hant'])(
    'matches the collector and its format arguments in %s',
    directory => {
      const strings = resources(directory);
      expect(consumed).toEqual(expect.arrayContaining([
        'android_diagnostic_logcat_heading',
        'android_diagnostic_exception_heading',
        'android_diagnostic_tombstone_hint',
      ]));
      expect(strings.map(({ key }) => key).sort()).toEqual(consumed);
      for (const { key, value } of strings) {
        expect(value.trim()).not.toBe('');
        expect(argumentsIn(value)).toEqual(argumentsIn(english.get(key)!));
      }
    },
  );
});
