import assert from 'node:assert/strict';
import { lstatSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { ALL_PACKAGE_PLATFORMS, classifyImpact } from '../classify-ci-impact.mjs';

const root = fileURLToPath(new URL('../../src-tauri/', import.meta.url));
const config = basename => JSON.parse(readFileSync(join(root, basename), 'utf8'));
const sizes = [32, 128];
const pngs = sizes.map(size => `../packaging/desktop-icons/${size}x${size}.png`);

test('Linux package and non-Windows default icon keep both authored PNGs in their original order', () => {
  const base = config('tauri.conf.json');
  assert.deepEqual(base.bundle.icon, [
    ...pngs, '../packaging/macos-metadata/icon.icns', '../packaging/windows/icon.ico',
  ]);
  assert.equal(base.bundle.windows.nsis.installerIcon, '../packaging/windows/icon.ico');
  for (const leg of ['linux', 'windows', 'macos-arm64', 'macos-x64', 'ios', 'android']) {
    assert.equal(config(`tauri.${leg}.conf.json`).bundle?.icon, undefined);
  }
  assert.ok(lstatSync(join(root, 'icons/icon.png')).isFile());
  for (const [i, size] of sizes.entries()) {
    const old = `icons/${size}x${size}.png`;
    assert.equal(lstatSync(join(root, old), { throwIfNoEntry: false }), undefined);
    const image = readFileSync(join(root, pngs[i]));
    assert.deepEqual([...image.subarray(0, 8)], [137, 80, 78, 71, 13, 10, 26, 10]);
    assert.equal(image.subarray(12, 16).toString('ascii'), 'IHDR');
    assert.equal(image.readUInt32BE(16), size);
    assert.equal(image.readUInt32BE(20), size);
    const { paths: oldPaths, ...oldImpact } = classifyImpact([`src-tauri/${old}`]);
    const { paths: newPaths, ...newImpact } = classifyImpact([pngs[i].slice(3)]);
    assert.deepEqual(newImpact, oldImpact);
    assert.deepEqual(newImpact.platforms, ALL_PACKAGE_PLATFORMS);
    assert.equal(newImpact.preflight, true);
    assert.deepEqual(newImpact.unregisteredScopes, []);
  }
});
