import assert from 'node:assert/strict';
import { readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { loadReleaseContract, releasePayloadMembers } from '../desktop-core/release-consumer.mjs';
import { linuxDebBindingViolations, linuxReleaseResourceRows } from './linux-deb-layout.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const config = () => JSON.parse(readFileSync(join(root, 'src-tauri/tauri.conf.json'), 'utf8'));

test('Linux maps the locked release resources and keeps the configured DEB files', () => {
  const manifest = JSON.parse(readFileSync(join(root, 'src-tauri/core-manifest.json'), 'utf8'));
  const members = releasePayloadMembers(loadReleaseContract(root, manifest), 'linux');
  assert.ok(members.length > 0);
  assert.deepEqual(linuxReleaseResourceRows(members), members.map(id => ({
    id, member: `_up_/resources/linux/${id}`,
  })));
  const cfg = config();
  assert.deepEqual(linuxDebBindingViolations(cfg), []);
  const deb = cfg.bundle.linux.deb;
  for (const [relative, mode] of [
    [deb.postInstallScript, 0o755], [deb.preRemoveScript, 0o755],
    [deb.files['/usr/share/polkit-1/actions/com.polarisarch.polaris.privacy.policy'], 0o644],
  ]) {
    const stat = statSync(join(root, 'src-tauri', relative));
    assert.ok(stat.isFile() && stat.size > 0);
    if (process.platform !== 'win32') assert.equal(stat.mode & 0o777, mode);
  }
});

test('Linux rejects wrong paths, duplicate release members and lost DEB bindings', () => {
  const cfg = config();
  delete cfg.bundle.linux.deb.postInstallScript;
  cfg.bundle.linux.deb.preRemoveScript = 'linux/polaris-postinst';
  cfg.bundle.linux.deb.files = {};
  assert.deepEqual(linuxDebBindingViolations(cfg).map(value => value.split(' ')[0]), [
    'bundle.linux.deb.postInstallScript', 'bundle.linux.deb.preRemoveScript', 'bundle.linux.deb.files',
  ]);
  for (const member of ['core-release/../escape', '/wrong/NOTICE', 'core-release//NOTICE',
                       'core-release/\\NOTICE', 'core-release/']) {
    assert.throws(() => linuxReleaseResourceRows([member]), /Invalid Linux release resource/);
  }
  assert.throws(() => linuxReleaseResourceRows(['core-release/LICENSE', 'core-release/LICENSE']),
    /Invalid Linux release resource/);
});
