import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { linuxBundleResourceRoot, linuxDebBindingViolations } from './linux-deb-layout.mjs';
import { buildLinuxDeb } from '../build-linux-deb.mjs';
import { readDesktopAppVersion } from './desktop-app-version.mjs';
import { inspectFormalArtifact } from './formal-package-selection.mjs';
import { classifyImpact } from '../classify-ci-impact.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const config = () => JSON.parse(readFileSync(join(root, 'app/product.json'), 'utf8'));

test('Linux checks executable hooks and non-executable DEB inputs before staging', () => {
  const cfg = config();
  assert.deepEqual(linuxDebBindingViolations(cfg), []);
  const deb = cfg.bundle.linux.deb;
  // Git preserves executability. The staged package below must have the exact modes.
  for (const [relative, executable] of [
    [deb.postInstallScript, true], [deb.preRemoveScript, true],
    [deb.files['/usr/share/polkit-1/actions/com.polarisarch.polaris.privacy.policy'], false],
  ]) {
    const stat = statSync(join(root, 'app', relative));
    assert.ok(stat.isFile() && stat.size > 0);
    if (process.platform !== 'win32') assert.equal(Boolean(stat.mode & 0o111), executable);
  }
});

test('standalone Debian fixture retains installed paths, control and payload modes', {
  skip: process.platform !== 'linux' || process.arch !== 'x64',
}, async t => {
  const fixture = mkdtempSync(join(tmpdir(), 'polaris-deb-layout-'));
  t.after(() => rmSync(fixture, { recursive: true, force: true }));
  const stage = (path, contents, mode) => {
    const destination = join(fixture, path);
    mkdirSync(dirname(destination), { recursive: true });
    if (contents === undefined) copyFileSync(join(root, path), destination);
    else writeFileSync(destination, contents, { mode });
  };
  const cfg = config(), deb = cfg.bundle.linux.deb;
  const policy = Object.keys(deb.files)[0];
  const version = readDesktopAppVersion(root);
  for (const name of ['Cargo.toml', 'app/Cargo.toml', 'app/product.json',
    'app/core-manifest.json', 'THIRD-PARTY-LICENSES.md', 'NOTICE', 'LICENSE']) stage(name);
  for (const path of [deb.postInstallScript, deb.preRemoveScript, ...Object.values(deb.files),
    ...cfg.bundle.icon.filter(path => path.endsWith('.png'))]) stage(path.replace(/^\.\.\//, ''));
  for (const name of ['polaris-helper', 'sing-box', 'libcronet.so', 'core-release/licenses/NOTICE']) {
    stage('resources/linux/' + name, name, name.endsWith('helper') || name.endsWith('sing-box') ? 0o755 : 0o644);
  }
  stage('resources/dashboard/index.html', 'dashboard fixture');
  stage('resources/data/fixture.srs', 'rule fixture');
  stage('resources/win/other.exe', 'excluded fixture');
  const app = join(fixture, 'inert-app');
  copyFileSync('/usr/bin/true', app);
  const output = join(fixture, 'bundle/deb');
  const packagePath = await buildLinuxDeb(app, output, fixture);
  const base = `Polaris_${version}_amd64`;
  assert.equal(packagePath, join(output, base + '.deb'));
  const data = join(output, base, 'data');
  const control = join(output, base, 'control');
  const tool = (program, args, input) => execFileSync(program, args, { input, encoding: 'utf8' });
  const field = name => tool('dpkg-deb', ['--field', packagePath, name]).trim();
  assert.equal(field('Package'), 'polaris');
  assert.equal(field('Version'), version);
  assert.equal(field('Architecture'), 'amd64');
  assert.equal(field('Maintainer'), cfg.bundle.publisher);
  assert.equal(field('Depends'), deb.depends.join(', '));
  assert.equal(field('Recommends'), deb.recommends.join(', '));
  assert.notEqual(field('Installed-Size'), '');
  assert.equal(tool('ar', ['t', packagePath]).trim(), 'debian-binary\ncontrol.tar.gz\ndata.tar.gz');

  const controlTar = execFileSync('dpkg-deb', ['--ctrl-tarfile', packagePath]);
  const controlList = tool('tar', ['--numeric-owner', '-tvf', '-'], controlTar);
  const members = tool('tar', ['-tf', '-'], controlTar).trim().split('\n');
  for (const [entry, input] of [['postinst', deb.postInstallScript], ['prerm', deb.preRemoveScript]]) {
    const member = members.find(name => name.replace(/^\.\//, '') === entry);
    assert.ok(member);
    const expected = readFileSync(join(root, 'app', input), 'utf8');
    assert.equal(tool('tar', ['-xOf', '-', '--', member], controlTar), expected);
    assert.equal(readFileSync(join(control, entry), 'utf8'), expected);
    assert.match(controlList, new RegExp('^-rwxr-xr-x +0/0.*' + entry + '$', 'm'));
  }
  const resourceRoot = linuxBundleResourceRoot(cfg);
  const payload = tool('dpkg-deb', ['--contents', packagePath]);
  for (const [mode, member] of [
    ['-rwxr-xr-x', 'usr/bin/polaris'],
    ['-rwxr-xr-x', resourceRoot + '/linux/polaris-helper'],
    ['-rwxr-xr-x', resourceRoot + '/linux/sing-box'],
    ['-rw-r--r--', resourceRoot + '/linux/libcronet.so'],
    ['-rw-r--r--', resourceRoot + '/dashboard/index.html'],
    ['-rw-r--r--', resourceRoot + '/data/fixture.srs'],
    ['-rw-r--r--', 'usr/lib/Polaris/_up_/NOTICE'],
    ['-rw-r--r--', 'usr/lib/Polaris/core-manifest.json'],
    ['-rw-r--r--', 'usr/share/icons/hicolor/32x32/apps/polaris.png'],
    ['-rw-r--r--', 'usr/share/icons/hicolor/128x128/apps/polaris.png'],
    ['-rw-r--r--', 'usr/share/applications/Polaris.desktop'],
    ['-rw-r--r--', policy.slice(1)],
  ]) {
    assert.ok(payload.split('\n').some(row => row.startsWith(mode + ' root/root') && row.endsWith('./' + member)), member);
    const digest = createHash('md5').update(readFileSync(join(data, member))).digest('hex');
    assert.ok(readFileSync(join(control, 'md5sums'), 'utf8').includes(digest + '  ' + member + '\n'), member);
  }
  assert.doesNotMatch(payload, /webkit|node_modules|other\.exe|libgsttauriasset|DEBIAN\//i);
  assert.deepEqual(readFileSync(join(data, 'usr/bin/polaris')), readFileSync(app));
  const inspected = await inspectFormalArtifact(packagePath, { requireInstalledDebApp: true });
  for (const [member, role] of [['usr/bin/polaris', 'app'], [resourceRoot + '/linux/polaris-helper', 'helper']]) {
    const row = inspected.checkedExecutables.find(entry => entry.member === member);
    assert.equal(row?.role, role);
    assert.equal(row.sha256, createHash('sha256').update(readFileSync(join(data, member))).digest('hex'));
  }
  assert.equal(readFileSync(join(data, 'usr/share/applications/Polaris.desktop'), 'utf8'),
    '[Desktop Entry]\nCategories=Utility;\nComment=' + cfg.bundle.shortDescription +
      '\nExec=polaris\nStartupWMClass=polaris\nIcon=polaris\nName=Polaris\nTerminal=false\nType=Application\n');

  await assert.rejects(buildLinuxDeb(app, output, fixture), { code: 'EEXIST' });
  const bad = join(fixture, 'bundle/bad');
  symlinkSync('libcronet.so', join(fixture, 'resources/linux/alias'));
  await assert.rejects(buildLinuxDeb(app, bad, fixture), /Expected regular Linux source file/);
  assert.throws(() => lstatSync(bad), { code: 'ENOENT' });
});

test('Linux carrier metadata keeps its installed path and distribution scope after moving checkout inputs', () => {
  const cfg = config();
  const { deb, appimage } = cfg.bundle.linux;
  const linuxInputs = ['scripts/build-linux-deb.mjs', 'scripts/lib/linux-deb-layout.mjs'];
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
    if (process.platform !== 'win32') assert.equal(stat.mode & 0o111, 0);
    linuxInputs.push(canonical, 'src-tauri/linux/' + file);
  }
  for (const path of linuxInputs) {
    const impact = classifyImpact([path]);
    assert.deepEqual(impact.platforms, ['linux']);
    assert.equal(impact.kernel, false);
    assert.equal(impact.android, false);
    assert.equal(impact.preflight, true);
    assert.deepEqual(impact.unregisteredScopes, []);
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
