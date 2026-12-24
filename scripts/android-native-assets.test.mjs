import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { globSync, readFileSync } from 'node:fs';
import { sep } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const repo = new URL('../', import.meta.url);
const android = 'app/mobile/android/app/src/main';
const resources = `${android}/res`;
const read = path => readFileSync(new URL(path, repo), 'utf8');

test('Android command bridge agrees with the Rust callers', async () => {
  await import('./check-android-bridge.mjs');
});

test('Android launchers use the checked-in brand assets at every density', () => {
  const manifest = JSON.parse(read('scripts/android-icons.manifest.json'));
  const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
  const source = 'assets/branding/polaris-logo.svg';
  assert.equal(manifest.source.path, source);
  assert.equal(sha256(readFileSync(new URL(source, repo))), manifest.source.sha256);

  const sizes = new Map();
  for (const [density, scale] of [['mdpi', 1], ['hdpi', 1.5], ['xhdpi', 2], ['xxhdpi', 3], ['xxxhdpi', 4]]) {
    for (const [suffix, dp] of [['', 48], ['_round', 48], ['_foreground', 108], ['_monochrome', 108]]) {
      sizes.set(`${resources}/mipmap-${density}/ic_launcher${suffix}.png`, dp * scale);
    }
  }
  const launcherNames = ['ic_launcher', 'ic_launcher_round'];
  const adaptive = launcherNames.map(name => `${resources}/mipmap-anydpi-v26/${name}.xml`);
  const expected = [...sizes.keys(), ...adaptive, `${resources}/values/ic_launcher_background.xml`].sort();
  const onDisk = globSync(`${resources}/**/ic_launcher*`, { cwd: fileURLToPath(repo) })
    .map(path => path.split(sep).join('/')).sort();
  assert.deepEqual(onDisk, expected);
  assert.deepEqual(Object.keys(manifest.files).sort(), expected);
  for (const path of expected) {
    const bytes = readFileSync(new URL(path, repo));
    assert.equal(sha256(bytes), manifest.files[path], path);
    const size = sizes.get(path);
    if (size !== undefined) {
      assert.equal(bytes.subarray(0, 8).toString('hex'), '89504e470d0a1a0a', path);
      assert.equal(bytes.subarray(12, 16).toString('ascii'), 'IHDR', path);
      assert.deepEqual([bytes.readUInt32BE(16), bytes.readUInt32BE(20)], [size, size], path);
    }
  }

  const application = read(`${android}/AndroidManifest.xml`).match(/<application\b[^>]*>/)?.[0] ?? '';
  assert.match(application, /\bandroid:icon="@mipmap\/ic_launcher"/);
  assert.match(application, /\bandroid:roundIcon="@mipmap\/ic_launcher_round"/);
  for (const path of adaptive) {
    const xml = read(path);
    assert.match(xml, /<adaptive-icon\b/, path);
    assert.match(xml, /<background\s+android:drawable="@color\/ic_launcher_background"/, path);
    assert.match(xml, /<foreground\s+android:drawable="@mipmap\/ic_launcher_foreground"/, path);
    assert.match(xml, /<monochrome\s+android:drawable="@mipmap\/ic_launcher_monochrome"/, path);
  }
});

function strings(directory, file, prefix) {
  const xml = read(`${resources}/${directory}/${file}.xml`).replace(/<!--[\s\S]*?-->/g, '');
  return new Map(Array.from(xml.matchAll(new RegExp(`<string name="(${prefix}\\w+)">([^<]*)</string>`, 'g')),
    ([, key, value]) => [key, value.trim()]));
}

function consumedStrings(files, prefix) {
  const source = files.map(file => read(`${android}/java/com/polaris2/app/vpn/${file}.kt`)).join('\n');
  return [...new Set(Array.from(source.matchAll(new RegExp(`R\\.string\\.(${prefix}\\w+)`, 'g')),
    ([, key]) => key))].sort();
}

test('Android notifications and quick controls supply all five app languages', () => {
  const consumed = consumedStrings(['ServiceNotification', 'BoxService'], 'notification_');
  assert.ok(consumed.length > 0);
  const english = strings('values', 'strings', 'quick_');
  for (const [directory, locale] of [
    ['values', 'en-US'], ['values-b+zh+Hans', 'zh-CN'], ['values-b+zh+Hant', 'zh-TW'],
    ['values-ru', 'ru'], ['values-fa', 'fa'],
  ]) {
    const notifications = strings(directory, 'strings', 'notification_');
    assert.deepEqual([...notifications.keys()].sort(), consumed, directory);
    for (const [key, text] of notifications) assert.ok(text, `${directory}/${key}`);

    const quick = strings(directory, 'strings', 'quick_');
    assert.deepEqual([...quick.keys()].sort(), [...english.keys()].sort(), directory);
    for (const [key, text] of quick) {
      assert.ok(text, `${directory}/${key}`);
      if (locale !== 'en-US') assert.notEqual(text, english.get(key), `${directory}/${key}`);
    }
    const { home } = JSON.parse(read(`ui/src/i18n/locales/${locale}.json`));
    assert.ok(home.routingGlobal && home.routingDirect, locale);
    assert.equal(quick.get('quick_routing_global'), home.routingGlobal, directory);
    assert.equal(quick.get('quick_routing_direct'), home.routingDirect, directory);
  }
});

test('Android diagnostic translations retain the collector keys and format arguments', () => {
  const prefix = 'android_diagnostic_';
  const consumed = consumedStrings(['DebugDiagnostics'], prefix);
  assert.ok(consumed.length > 0);
  const english = strings('values', 'diagnostics', prefix);
  const argumentsIn = text => (text.match(/%\d+\$[ds]/g) ?? []).sort();
  for (const directory of ['values', 'values-b+zh+Hans', 'values-b+zh+Hant']) {
    const diagnostics = strings(directory, 'diagnostics', prefix);
    assert.deepEqual([...diagnostics.keys()].sort(), consumed, directory);
    for (const [key, text] of diagnostics) {
      assert.ok(text, `${directory}/${key}`);
      assert.deepEqual(argumentsIn(text), argumentsIn(english.get(key)), `${directory}/${key}`);
    }
  }
});
