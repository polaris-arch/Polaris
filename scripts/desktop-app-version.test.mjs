import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { cargoDesktopAppVersion, readDesktopAppVersion } from './lib/desktop-app-version.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const cargo = readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8');
const native = readDesktopAppVersion(root);
const base = JSON.parse(readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8'));
const appCargo = readFileSync(new URL('../src-tauri/Cargo.toml', import.meta.url), 'utf8');
const changed = '8.7.6-dev.2+build.7';
const withCargo = value => cargo.replace('version = "' + native + '"', 'version = "' + value + '"');

test('Desktop App version comes from the one inherited Cargo workspace field', () => {
  for (const value of [native, changed, '8.7.6-rc.1', '8.7.6+release.0']) {
    assert.equal(cargoDesktopAppVersion(withCargo(value), appCargo), value);
  }
  for (const invalid of [withCargo('08.7.6'), withCargo('8.7.6-rc.01'),
    cargo.replace('version = "' + native + '"', '# version omitted'),
    cargo.replace('version = "' + native + '"', 'version = "' + native + '"\nversion = "1.2.3"'),
    cargo + '\n[workspace.package]\nversion = "1.2.3"\n']) {
    assert.throws(() => cargoDesktopAppVersion(invalid, appCargo), /Cargo.+workspace\.package/);
  }
  assert.throws(() => cargoDesktopAppVersion(cargo, appCargo.replace('version.workspace = true',
    'version = "8.7.6"')), /inherit the workspace version/);
});

function runScript(script, args, overrides, assets) {
  const url = new URL('./' + script, import.meta.url).href;
  // Only the named inputs are simulated. The production script entrypoint and
  // its receipt/exit behavior run unchanged, with no package-producing tools.
  const mock = [
    'export * from "node:fs";',
    'import * as fs from "node:fs";',
    'import { resolve } from "node:path";',
    'const changes = new Map(' + JSON.stringify(overrides.map(([name, bytes]) =>
      [fileURLToPath(new URL('../' + name, import.meta.url)), bytes])) + ');',
    'const assetDir = ' + JSON.stringify(fileURLToPath(new URL('../.desktop-assets-version-fixture', import.meta.url))) + ';',
    'const assets = ' + JSON.stringify(assets ?? null) + ';',
    'const isAssetDir = path => assets !== null && resolve(String(path)) === assetDir;',
    'export function existsSync(path) { return isAssetDir(path) || fs.existsSync(path); }',
    'export function statSync(path, ...args) {',
    '  return isAssetDir(path) ? { isDirectory: () => true, dev: 1n, ino: 2n } : fs.statSync(path, ...args);',
    '}',
    'export function realpathSync(path, ...args) { return isAssetDir(path) ? assetDir : fs.realpathSync(path, ...args); }',
    'export function readdirSync(path, ...args) {',
    '  return isAssetDir(path) ? assets.map(name => ({ name, isDirectory: () => false, isSymbolicLink: () => false, isFile: () => true })) : fs.readdirSync(path, ...args);',
    '}',
    'export function readFileSync(path, ...rest) {',
    '  const name = resolve(String(path));',
    '  if (!changes.has(name)) return fs.readFileSync(path, ...rest);',
    '  const value = changes.get(name);',
    '  if (value === null) throw Error("Retired version input read");',
    '  return typeof rest[0] === "string" ? value : Buffer.from(value);',
    '}',
  ].join('\n');
  const byScript = {
    'node:child_process': 'export * from "node:child_process"; export function execFileSync() {throw Error("fixture reached local producer boundary");}',
    './desktop-core/release-consumer.mjs': 'export function releaseInstallationContract() {return {platforms: Object.fromEntries(["linux","win","mac-arm64","mac-x64"].map(name => [name, {core:{member:"sing-box"}}]))};} export function verifyPackagedRelease() {}',
    './lib/core-identity.mjs': 'export * from ' + JSON.stringify(new URL('lib/core-identity.mjs', import.meta.url).href) +
      '; export function writeSelectedCoreManifest(_directory, _contract, platform, version) {console.log("receipt " + platform + " " + version);return {id:"fixture"};}',
  };
  const modules = script === 'prepare-core-identity.mjs' ? Object.fromEntries(Object.entries(byScript).slice(1))
    : script === 'local-package.mjs' ? { 'node:child_process': byScript['node:child_process'] } : {};
  const code = 'const fixture = ' + JSON.stringify({ url, args, mock, modules }) + ';\n' + [
    'import { registerHooks } from "node:module";',
    'import { fileURLToPath } from "node:url";',
    'registerHooks({resolve(spec, context, next) {',
    '  const input = (spec === "node:fs" || spec === "fs") && !context.parentURL?.startsWith("data:") ? fixture.mock : context.parentURL === fixture.url ? fixture.modules[spec] : undefined;',
    '  if (input) return {url:"data:text/javascript;base64,"+Buffer.from(input).toString("base64"),format:"module",shortCircuit:true};',
    '  return next(spec, context);',
    '}});',
    'process.argv = [process.execPath, fileURLToPath(fixture.url), ...fixture.args];',
    'await import(fixture.url);',
  ].join('\n');
  return spawnSync(process.execPath, ['--input-type=module', '-e', code], {
    cwd: root, env: { ...process.env, APP_VERSION: 'not-the-app-version' }, encoding: 'utf8', timeout: 15000,
  });
}

test('actual desktop install identity writer takes native App version for all four release platforms', () => {
  for (const platform of ['linux', 'win', 'mac-arm64', 'mac-x64']) {
    const result = runScript('prepare-core-identity.mjs', ['--platform=' + platform], [
      ['Cargo.toml', withCargo(changed)], ['src-tauri/tauri.conf.json', null],
    ]);
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, new RegExp('receipt ' + platform + ' ' + changed.replace(/[.+]/g, '\\$&')));
  }
});

test('actual release confs bind the old launcher default to the desktop product identity', () => {
  const canonical = 'packaging/desktop-product-identifier.txt';
  const expected = readFileSync(new URL('../' + canonical, import.meta.url), 'utf8').trim();
  assert.equal(expected, base.identifier);
  const mutated = [
    [['src-tauri/tauri.conf.json', JSON.stringify({ ...base, identifier: 'com.polaris.app' })]],
    [[canonical, 'com.polarisarch.polaris.stale\n']],
    [[canonical, '\u00a0' + expected + '\n']],
  ];
  for (const [index, input] of [[], ...mutated].entries()) {
    const run = runScript('verify-packaging.mjs', ['confs'], input);
    assert.ifError(run.error);
    const reason = /checked-in bundle identifier must match packaging\/desktop-product-identifier\.txt/u;
    if (index === 0) assert.doesNotMatch(run.stderr, reason);
    else {
      assert.equal(run.status, 1, run.stderr);
      assert.match(run.stderr, reason);
    }
  }
});

test('actual legacy release confs and local producer reject mismatched versions at their own boundaries', () => {
  const releases = [[], [['Cargo.toml', withCargo(changed)]],
    [['src-tauri/tauri.conf.json', JSON.stringify({ ...base, version: changed })]]];
  for (const [index, overrides] of releases.entries()) {
    const result = runScript('verify-packaging.mjs', ['confs'], overrides);
    assert.ifError(result.error);
    if (index) {
      assert.equal(result.status, 1, result.stderr);
      assert.match(result.stderr, /Desktop App identity: Desktop bundle version differs/);
    } else assert.doesNotMatch(result.stderr, /Desktop App identity:/);
    if (!['linux', 'darwin'].includes(process.platform)) continue;
    const arg = process.platform === 'darwin' ? '--platform=mac-arm64' : '--platform=linux';
    const local = runScript('local-package.mjs', [arg], overrides);
    assert.ifError(local.error);
    assert.equal(local.status, 1, local.stderr);
    if (index) {
      assert.match(local.stderr, /Desktop bundle version differs/);
      assert.doesNotMatch(local.stderr, /fixture reached local producer boundary/);
    } else assert.match(local.stderr, /fixture reached local producer boundary/);
  }
});

test('formal asset names follow the Cargo generation without reading the legacy version mirror', () => {
  const releaseVersion = '8.7.6-rc.1';
  const inventory = {
    linux: ['amd64-linux.deb', 'amd64-linux.AppImage'],
    windows: ['x64-win-setup.exe', 'x64-win-Portable.zip'],
    'macos-arm64': ['aarch64-mac.dmg'],
    'macos-x64': ['x64-mac.dmg'],
    android: ['arm64-v8a-android.apk', 'armeabi-v7a-android.apk', 'universal-android.apk'],
  };
  for (const label of ['linux', 'windows', 'macos-arm64', 'macos-x64', 'release-all']) {
    const suffixes = label === 'release-all' ? Object.values(inventory).flat() : inventory[label];
    const names = version => suffixes.map(suffix => 'Polaris_' + version + '_' + suffix)
      .concat(label === 'release-all' ? ['SHA256SUMS'] : []);
    const args = ['assets', '--label', label, '--dir', '.desktop-assets-version-fixture', '--names-only'];
    const cargoInput = ['Cargo.toml', withCargo(releaseVersion)];
    const accepted = runScript('verify-packaging.mjs', args,
      [cargoInput, ['src-tauri/tauri.conf.json', null]], names(releaseVersion));
    assert.ifError(accepted.error);
    assert.equal(accepted.status, 0, accepted.stderr);
    assert.match(accepted.stdout, /仅命名口径/);
    const stale = runScript('verify-packaging.mjs', args,
      [cargoInput, ['src-tauri/tauri.conf.json', JSON.stringify({ ...base, version: native })]], names(native));
    assert.ifError(stale.error);
    assert.equal(stale.status, 1, stale.stderr);
    assert.match(stale.stderr, /正式资产命名\/集合不符/);
    assert.match(stale.stderr, /Polaris_8\.7\.6-rc\.1_/);
  }
  const malformed = runScript('verify-packaging.mjs', ['assets', '--label', 'macos-x64',
    '--dir', '.desktop-assets-version-fixture', '--names-only'], [
    ['Cargo.toml', withCargo('08.7.6')], ['src-tauri/tauri.conf.json', null],
  ], ['Polaris_' + native + '_x64-mac.dmg']);
  assert.ifError(malformed.error);
  assert.equal(malformed.status, 1, malformed.stderr);
  assert.match(malformed.stderr, /Desktop asset version: Cargo.*workspace\.package/);
  assert.doesNotMatch(malformed.stderr, /Retired version input read/);
});
