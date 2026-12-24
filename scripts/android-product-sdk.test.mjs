import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { androidGradleSdkLevels, androidGradleVersionCode, apkPermissions, apkSdkLevelViolations,
  readAndroidProductSdkLevels, readAndroidProductVersionCode } from './verify-apk.mjs';

const product = readAndroidProductSdkLevels();
const productFile = new URL('../app/mobile/android/app/build.gradle.kts', import.meta.url);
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

test('Android product API uses the Gradle defaultConfig for bindgen and APK checks', () => {
  assert.deepEqual(product, { minSdk: 26, targetSdk: 37 });
  const gradle = readFileSync(productFile, 'utf8');
  for (const mutant of [
    gradle.replace('minSdk = 26', 'minSdk = libs.versions.minSdk.get().toInt()'),
    gradle.replace('targetSdk = 37', '// targetSdk omitted'),
    gradle.replace('minSdk = 26', 'minSdk = 26\n        minSdk = 26'),
    gradle.replace('targetSdk = 37', 'targetSdk = 25'),
  ]) assert.throws(() => androidGradleSdkLevels(mutant), /Android product defaultConfig/);
});

test('Android release versionCode is read from the Gradle source used by AGP', () => {
  const gradle = readFileSync(productFile, 'utf8');
  assert.match(gradle, /\.map\(String::toInt\)\.getOrElse\(sourceVersionCode\)/u);
  assert.match(gradle, /^        versionCode = productVersionCode$/mu);
  assert.equal(readAndroidProductVersionCode(), androidGradleVersionCode(gradle));
  assert.equal(androidGradleVersionCode('val sourceVersionCode = 314159 // sample\r\n'), 314159);
  for (const invalid of ['', '0', '"314159"', '314000 + 159', '2147483648', '1\nval sourceVersionCode = 2']) {
    assert.throws(() => androidGradleVersionCode(`val sourceVersionCode = ${invalid}`), /one literal sourceVersionCode/);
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
