import assert from 'node:assert/strict';
import { lstatSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { macosInfoLocalizationRows, macosInfoLocalizationViolations } from './macos-info-localizations.mjs';

const sourceRoot = fileURLToPath(new URL('../../src-tauri/', import.meta.url));
const config = () => JSON.parse(readFileSync(join(sourceRoot, 'tauri.conf.json'), 'utf8'));

test('macOS localized InfoPlist bindings match all reviewed producer inputs and destination paths', () => {
  const cfg = config();
  const knownLocales = ['en', 'zh-Hans', 'zh-Hant', 'ru', 'fa'];
  const resources = knownLocales.map(locale => `${locale}.lproj/InfoPlist.strings`);
  assert.deepEqual(macosInfoLocalizationRows.map(row => row.resource), resources);
  assert.deepEqual(macosInfoLocalizationViolations(cfg), []);
  for (const { source, destination, resource } of macosInfoLocalizationRows) {
    assert.equal(destination, `Resources/${resource}`);
    assert.equal(source, `macos-localizations/${resource}`);
    const path = join(sourceRoot, source);
    assert.ok(lstatSync(path).isFile());
    assert.match(readFileSync(path, 'utf8'), /"NSLocationUsageDescription"\s*=\s*"[^"]+"/);
  }
});

test('macOS localized InfoPlist source swaps and dropped bindings fail separately', () => {
  const cfg = config();
  const files = cfg.bundle.macOS.files;
  const [en, hans, hant, ru] = macosInfoLocalizationRows;
  files[en.destination] = hans.source;
  files[hans.destination] = en.source;
  delete files[hant.destination];
  files['Resources/other'] = 'some-other-input';
  const violations = macosInfoLocalizationViolations(cfg);
  assert.equal(violations.length, 3);
  for (const { destination } of [en, hans, hant]) {
    assert.ok(violations.some(line => line.includes(destination)));
  }
  assert.ok(!violations.some(line => line.includes(ru.destination)));
});
