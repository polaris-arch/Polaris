import assert from 'node:assert/strict';
import { lstatSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { macosBundleIconSource, macosBundleIconViolations, macosInfoLocalizationRows, macosInfoLocalizationViolations, macosInfoOverrideSource, macosInfoOverrideViolations } from './macos-info-localizations.mjs';
import { classifyImpact } from '../classify-ci-impact.mjs';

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
    assert.equal(source, `../packaging/macos-localizations/${resource}`);
    const path = join(sourceRoot, source), stat = lstatSync(path);
    assert.ok(stat.isFile());
    if (process.platform !== 'win32') assert.equal(stat.mode & 0o777, 0o644);
    assert.match(readFileSync(path, 'utf8'), /"NSLocationUsageDescription"\s*=\s*"[^"]+"/);
  }
});

test('each former Mac source path is not a producer input but still selects both Mac legs in historical diffs', () => {
  for (const { destination, resource, source } of macosInfoLocalizationRows) {
    const old = `macos-localizations/${resource}`;
    const cfg = config();
    cfg.bundle.macOS.files[destination] = old;
    const violations = macosInfoLocalizationViolations(cfg);
    assert.equal(violations.length, 1);
    assert.ok(violations[0].includes(destination));
    for (const path of [source.slice(3), `src-tauri/${old}`]) {
      const impact = classifyImpact([path]);
      assert.deepEqual(impact.platforms, ['macos-arm64', 'macos-x64']);
      assert.equal(impact.kernel, false);
      assert.equal(impact.android, false);
      assert.equal(impact.preflight, true);
      assert.deepEqual(impact.unregisteredScopes, []);
    }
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

test('both macOS producers inherit the relocated metadata override without losing their implicit plist', () => {
  const cfg = config();
  assert.deepEqual(macosInfoOverrideViolations(cfg), []);
  const old = 'Info.macos.plist';
  assert.equal(lstatSync(join(sourceRoot, old), { throwIfNoEntry: false }), undefined);
  assert.match(readFileSync(join(sourceRoot, 'Info.plist'), 'utf8'), /<key>CFBundleLocalizations<\/key>/);
  const override = join(sourceRoot, macosInfoOverrideSource);
  const stat = lstatSync(override);
  assert.ok(stat.isFile());
  if (process.platform !== 'win32') assert.equal(stat.mode & 0o777, 0o644);
  assert.match(readFileSync(override, 'utf8'), /<key>NSLocationUsageDescription<\/key>\s*<string>[^<]+<\/string>/);
  for (const arch of ['arm64', 'x64']) {
    const overlay = JSON.parse(readFileSync(join(sourceRoot, `tauri.macos-${arch}.conf.json`), 'utf8'));
    assert.equal(overlay.bundle.macOS?.infoPlist, undefined);
  }
  for (const path of [`src-tauri/${old}`, macosInfoOverrideSource.slice(3)]) {
    const impact = classifyImpact([path]);
    assert.deepEqual(impact.platforms, ['macos-arm64', 'macos-x64']);
    assert.equal(impact.android, false);
    assert.equal(impact.kernel, false);
    assert.equal(impact.preflight, true);
    assert.deepEqual(impact.unregisteredScopes, []);
  }
  for (const infoPlist of [old, null, 'Info.plist']) {
    cfg.bundle.macOS.infoPlist = infoPlist;
    assert.equal(macosInfoOverrideViolations(cfg).length, 1);
  }
});

test('both Mac producers inherit the same ICNS basename without changing other icons', () => {
  const cfg = config();
  assert.deepEqual(macosBundleIconViolations(cfg), []);
  assert.equal(lstatSync(join(sourceRoot, 'icons/icon.icns'), { throwIfNoEntry: false }), undefined);
  const canonical = join(sourceRoot, macosBundleIconSource);
  assert.ok(lstatSync(canonical).isFile());
  const icon = readFileSync(canonical);
  assert.equal(icon.subarray(0, 4).toString('ascii'), 'icns');
  assert.equal(icon.readUInt32BE(4), icon.length);
  assert.deepEqual(cfg.bundle.icon.filter(path => !path.endsWith('.icns')),
    ['../packaging/desktop-icons/32x32.png', '../packaging/desktop-icons/128x128.png', '../packaging/windows/icon.ico']);
  assert.equal(cfg.bundle.windows.nsis.installerIcon, '../packaging/windows/icon.ico');
  for (const arch of ['arm64', 'x64']) {
    const overlay = JSON.parse(readFileSync(join(sourceRoot, `tauri.macos-${arch}.conf.json`), 'utf8'));
    assert.equal(overlay.bundle.icon, undefined);
  }
  const impact = classifyImpact([macosBundleIconSource.slice(3)]);
  assert.deepEqual(impact.platforms, ['macos-arm64', 'macos-x64']);
  assert.equal(impact.android, false);
  assert.equal(impact.preflight, true);
  assert.deepEqual(impact.unregisteredScopes, []);
  for (const icns of [[], ['icons/icon.icns'], [macosBundleIconSource, 'duplicate.icns']]) {
    cfg.bundle.icon = icns;
    assert.equal(macosBundleIconViolations(cfg).length, 1);
  }
});
