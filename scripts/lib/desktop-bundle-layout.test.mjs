import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { loadReleaseContract, releasePayloadMembers } from '../desktop-core/release-consumer.mjs';
import { desktopBundleCoreDirectory, desktopBundleReleaseRows } from './desktop-bundle-layout.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const prefixes = {
  linux: '_up_/resources/linux',
  win: '_up_/resources/win',
  'mac-arm64': '_up_/resources/mac-arm64',
  'mac-x64': '_up_/resources/mac-x64',
};

test('each desktop carrier keeps its exact resource paths for the locked release members', () => {
  const manifest = JSON.parse(readFileSync(new URL('../../src-tauri/core-manifest.json', import.meta.url), 'utf8'));
  const contract = loadReleaseContract(root, manifest);
  assert.deepEqual(Object.keys(contract.platforms).sort(), Object.keys(prefixes).sort());
  for (const [platform, prefix] of Object.entries(prefixes)) {
    const members = releasePayloadMembers(contract, platform);
    assert.ok(members.length > 0);
    assert.equal(desktopBundleCoreDirectory(platform), prefix);
    assert.deepEqual(desktopBundleReleaseRows(platform, members), members.map(id => ({
      id, member: prefix + '/' + id,
    })));
  }
});

test('desktop carrier rejects unknown platforms, aliased paths and duplicate release members', () => {
  for (const platform of ['__proto__', 'constructor', '../win', 'linux/../win']) {
    assert.throws(() => desktopBundleCoreDirectory(platform), /Invalid desktop release platform/);
  }
  for (const platform of Object.keys(prefixes)) {
    for (const member of ['core-release/../NOTICE', 'core-release//NOTICE', 'core-release/\\NOTICE',
      'core-release/\x00NOTICE', '../NOTICE']) {
      assert.throws(() => desktopBundleReleaseRows(platform, [member]), /Invalid desktop release resource member/);
    }
    assert.throws(() => desktopBundleReleaseRows(platform, ['core-release/LICENSE', 'core-release/LICENSE']),
      /Invalid desktop release resource member/);
  }
});
