import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { androidGradleSdkLevels, apkPermissions, apkSdkLevelViolations, readAndroidProductSdkLevels,
  verifyLegacyAndroidSdkOverlay } from './verify-apk.mjs';

const product = readAndroidProductSdkLevels();
const productFile = new URL('../src-tauri/gen/android/app/build.gradle.kts', import.meta.url);
const overlayFile = new URL('../src-tauri/tauri.android.conf.json', import.meta.url);
const uri = 'http://schemas.android.com/apk/res/android';
const min = '      A: ' + uri + ':minSdkVersion(0x0101020c)=0x0000001a';
const target = '      A: ' + uri + ':targetSdkVersion(0x01010270)=0x00000025';
const sdk = '    E: uses-sdk (line=7)\n';

// AAPT2 XmlPrinter format, with the attribute IDs independently recovered from
// the original compiled fixture in scripts/fixtures/aapt2; this is synthetic
// content carrying the current Polaris product's API levels, not a build.
const manifest = (attributes = [min, target], element = sdk) =>
  'N: android=' + uri + ' (line=2)\n  E: manifest (line=2)\n' + element +
  attributes.join('\n') + '\n    E: application (line=12)\n';

function observe(xml) {
  const calls = [];
  const out = apkPermissions('fixture.apk', { bin: '/fixture/aapt2', run(bin, args) {
    assert.equal(bin, '/fixture/aapt2');
    calls.push(args);
    return Buffer.from(args[1] === 'permissions' ? 'package: com.polarisarch.polaris\n' : xml);
  } });
  assert.deepEqual(calls, [
    ['dump', 'permissions', 'fixture.apk'],
    ['dump', 'xmltree', '--file', 'AndroidManifest.xml', 'fixture.apk'],
  ]);
  return out.sdkLevels;
}

test('Android product API uses Gradle; an incompatible default legacy overlay cannot supply bindgen defaults', () => {
  assert.deepEqual(product, { minSdk: 26, targetSdk: 37 });
  const gradle = readFileSync(productFile, 'utf8');
  for (const mutant of [
    gradle.replace('minSdk = 26', 'minSdk = libs.versions.minSdk.get().toInt()'),
    gradle.replace('targetSdk = 37', '// targetSdk omitted'),
    gradle.replace('minSdk = 26', 'minSdk = 26\n        minSdk = 26'),
    gradle.replace('targetSdk = 37', 'targetSdk = 25'),
  ]) assert.throws(() => androidGradleSdkLevels(mutant), /Android product defaultConfig/);
  const overlay = JSON.parse(readFileSync(overlayFile, 'utf8'));
  assert.doesNotThrow(() => verifyLegacyAndroidSdkOverlay(overlay, product.minSdk));
  for (const minSdkVersion of [undefined, '26', 24, 27]) {
    overlay.bundle.android.minSdkVersion = minSdkVersion;
    assert.throws(() => verifyLegacyAndroidSdkOverlay(overlay, product.minSdk), /legacy Android overlay/);
  }
});

test('Android SDK acquisition uses the actual AAPT2 manifest path and compares both compiled API levels', () => {
  for (const xml of [
    manifest(),
    manifest([min.replace('0x0000001a', '26'), target.replace('0x00000025', '37')]),
    manifest([min + ' (Raw: "26")', target + ' (Raw: "37")']).replaceAll('\n', '\r\n'),
  ]) assert.deepEqual(apkSdkLevelViolations(observe(xml), product), []);
  for (const [mk, tk] of [[24, 37], [26, 36], [26, 38], [27, 37]]) {
    const actual = observe(manifest([min.replace('0x0000001a', String(mk)), target.replace('0x00000025', String(tk))]));
    assert.deepEqual(actual, { minSdk: mk, targetSdk: tk });
    assert.match(apkSdkLevelViolations(actual, product)[0], new RegExp(mk + '/' + tk));
  }
});

test('Android SDK acquisition fails closed on missing, duplicate and malformed AAPT2 Android attributes', () => {
  for (const xml of [
    manifest([min]),
    manifest([target]),
    manifest([min, target, min]),
    manifest([min, target, target]),
    manifest() + sdk + min + '\n' + target + '\n',
    manifest([min, target], '    E: application (line=7)\n      E: uses-sdk (line=8)\n'),
    manifest([min, target], ''),
    manifest([min.replace('0x0101020c', '0x01010270'), target]),
    manifest([min, target.replace(uri, 'http://example.invalid/foreign')]),
    manifest([min, target.replace('0x00000025', '"Preview"')]),
    manifest([min, target.replace('0x00000025', '-37')]),
    manifest([min, target.replace('0x00000025', '@0x01010270')]),
    manifest([min, target.replace('0x00000025', '4294967297')]),
    manifest([min, target.replace('0x00000025', '25')]),
  ]) {
    const actual = observe(xml);
    assert.equal(actual, null, xml);
    assert.match(apkSdkLevelViolations(actual, product)[0], /唯一且完整/);
  }
});
