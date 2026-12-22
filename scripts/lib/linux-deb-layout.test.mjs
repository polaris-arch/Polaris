import assert from 'node:assert/strict';
import { lstatSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { linuxDebBindingViolations } from './linux-deb-layout.mjs';
import { classifyImpact } from '../classify-ci-impact.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const config = () => JSON.parse(readFileSync(join(root, 'src-tauri/tauri.conf.json'), 'utf8'));

test('Linux keeps the configured DEB files with the required permissions', () => {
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

test('Linux carrier metadata keeps its installed path and distribution scope after moving checkout inputs', () => {
  const cfg = config();
  const { deb, appimage } = cfg.bundle.linux;
  const rows = [
    ['deb', '/usr/share/polkit-1/actions', 'com.polarisarch.polaris.privacy.policy', deb.files, appimage.files],
    ['appimage', '/usr/share/metainfo', 'com.polarisarch.polaris.appdata.xml', appimage.files, deb.files],
  ];
  for (const [carrier, installDir, file, own, other] of rows) {
    const installed = installDir + '/' + file;
    const canonical = 'packaging/linux/' + carrier + '/' + file;
    assert.equal(own[installed], '../' + canonical);
    assert.ok(!Object.hasOwn(other, installed));
    const stat = lstatSync(join(root, canonical));
    assert.ok(stat.isFile() && stat.size > 0);
    if (process.platform !== 'win32') assert.equal(stat.mode & 0o777, 0o644);
    for (const path of [canonical, 'src-tauri/linux/' + file]) {
      const impact = classifyImpact([path]);
      assert.deepEqual(impact.platforms, ['linux']);
      assert.equal(impact.kernel, false);
      assert.equal(impact.android, false);
      assert.equal(impact.preflight, true);
      assert.deepEqual(impact.unregisteredScopes, []);
    }
  }
});

test('Linux does not admit either retired Debian hook source path', () => {
  for (const [key, oldPath] of [['postInstallScript', 'linux/polaris-postinst'], ['preRemoveScript', 'linux/polaris-prerm']]) {
    const cfg = config();
    cfg.bundle.linux.deb[key] = oldPath;
    assert.deepEqual(linuxDebBindingViolations(cfg).map(value => value.split(' ')[0]), [
      'bundle.linux.deb.' + key,
    ]);
  }
});

test('Linux rejects lost DEB bindings', () => {
  const cfg = config();
  delete cfg.bundle.linux.deb.postInstallScript;
  cfg.bundle.linux.deb.preRemoveScript = cfg.bundle.linux.deb.preRemoveScript.replace('/prerm', '/postinst');
  cfg.bundle.linux.deb.files = {};
  assert.deepEqual(linuxDebBindingViolations(cfg).map(value => value.split(' ')[0]), [
    'bundle.linux.deb.postInstallScript', 'bundle.linux.deb.preRemoveScript', 'bundle.linux.deb.files',
  ]);
});
