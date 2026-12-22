import assert from 'node:assert/strict';
import { lstatSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { classifyImpact } from '../classify-ci-impact.mjs';

const sourceRoot = fileURLToPath(new URL('../../src-tauri/', import.meta.url));
const readConfig = filename => JSON.parse(readFileSync(join(sourceRoot, filename), 'utf8'));
const canonical = '../packaging/windows/icon.ico';

test('formal and local Windows inherit one ICO for both executable and NSIS without altering other icons', () => {
  const base = readConfig('tauri.conf.json');
  const win = readConfig('tauri.windows.conf.json');
  assert.deepEqual(base.bundle.icon.filter(path => path.endsWith('.ico')), [canonical]);
  assert.equal(base.bundle.windows.nsis.installerIcon, canonical);
  assert.equal(win.bundle.icon, undefined);
  assert.equal(win.bundle.windows?.nsis?.installerIcon, undefined);
  assert.deepEqual(base.bundle.icon.filter(path => !path.endsWith('.ico')),
    ['../packaging/desktop-icons/32x32.png', '../packaging/desktop-icons/128x128.png', '../packaging/macos-metadata/icon.icns']);
  assert.equal(lstatSync(join(sourceRoot, 'icons/icon.ico'), { throwIfNoEntry: false }), undefined);
  assert.ok(lstatSync(join(sourceRoot, 'icons/icon.png')).isFile());
  const icon = readFileSync(join(sourceRoot, canonical));
  assert.equal(icon.readUInt16LE(0), 0);
  assert.equal(icon.readUInt16LE(2), 1);
  assert.ok(icon.readUInt16LE(4) > 0);

  const impact = classifyImpact([canonical.slice(3)]);
  assert.deepEqual(impact.platforms, ['windows']);
  assert.equal(impact.android, false);
  assert.equal(impact.preflight, true);
  assert.deepEqual(impact.unregisteredScopes, []);
  assert.ok(classifyImpact(['src-tauri/icons/icon.ico']).platforms.includes('windows'));
});
