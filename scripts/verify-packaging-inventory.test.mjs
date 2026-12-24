import assert from 'node:assert/strict';
import { spawnSync, execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync, cpSync, readdirSync, statSync, symlinkSync, renameSync, linkSync, realpathSync, truncateSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test, before, after } from 'node:test';
import { copyPackagingSource, fixtureTar, writeFormalAssets } from './lib/formal-package-fixtures.mjs';
import { cronetFixture, fixtureContract, fixtureManifest } from './lib/cronet-payload.test.mjs';
import { assetNames } from './release-assets.mjs';
import { selectedCoreManifest } from './lib/core-identity.mjs';
import { createHash } from 'node:crypto';
import { loadReleaseContract, releasePayloadMembers } from './desktop-core/release-consumer.mjs';

const repo = fileURLToPath(new URL('../', import.meta.url));
let cleanRepo, verifier;
before(() => {
  cleanRepo = mkdtempSync(join(tmpdir(), 'polaris-formal-packaging-source-'));
  copyPackagingSource(repo, cleanRepo);
  verifier = join(cleanRepo, 'scripts/verify-packaging.mjs');
});
after(() => { if (cleanRepo) rmSync(cleanRepo, { recursive: true, force: true }); });
const count = Number(readFileSync(join(repo, 'app/build.rs'), 'utf8')
  .match(/^const EXPECTED_SRS_COUNT: usize = (\d+);$/m)?.[1]);
assert.ok(count > 0, 'fixture count must come from the actual build source');

// Inert staging members exercise the actual inventory CLI, not production packages.
function fixture(t, label, extra = [], mutate = () => {}, selectionRepo = repo) {
  if (selectionRepo === repo) selectionRepo=cleanRepo;
  const root = mkdtempSync(join(tmpdir(), 'polaris-helper-setup-inventory-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const core = { linux: 'linux', windows: 'win', 'macos-x64': 'mac-x64', 'macos-arm64': 'mac-arm64' }[label];
  const suffix = label === 'windows' ? '.exe' : '';
  const manifest = JSON.parse(readFileSync(join(selectionRepo, 'app/core-manifest.json')));
  const release = loadReleaseContract(selectionRepo, manifest);
  const legalMembers = releasePayloadMembers(release, core);
  const members = [
    'core-manifest.json', '_up_/LICENSE', '_up_/NOTICE', '_up_/THIRD-PARTY-LICENSES.md',
    ...Array.from({ length: count }, (_, i) => `_up_/resources/data/fixture-${i}.srs`),
    '_up_/resources/dashboard/index.html', '_up_/resources/dashboard/assets/fixture.js',
    '_up_/resources/dashboard/licenses/fixture.txt', '_up_/resources/dashboard/favicon.ico',
    '_up_/resources/dashboard/favicon.svg', '_up_/resources/dashboard/apple-touch-icon-180x180.png',
    `_up_/resources/${core}/core-manifest.json`,
    `_up_/resources/${core}/sing-box${suffix}`, `_up_/resources/${core}/polaris-helper${suffix}`,
    ...(['linux', 'windows'].includes(label) ? [`_up_/resources/${core}/libcronet.${label === 'windows' ? 'dll' : 'so'}`] : []),
    ...legalMembers.map((member) => `_up_/resources/${core}/${member}`), ...extra,
  ];
  const scopes = label === 'windows' ? [root]
    : label.startsWith('macos-') ? [join(root, 'macos/Polaris.app/Contents/Resources')]
      : [join(root, 'deb/usr/lib/Polaris'), join(root, 'appimage/Polaris.AppDir/usr/lib/Polaris')];
  for (const scope of scopes) for (const member of members) {
    const path = join(scope, member);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, 'inert inventory fixture');
  }
  const main=join(root,label==='linux'?'deb/usr/bin/polaris':label==='windows'?'polaris.exe':'macos/Polaris.app/Contents/MacOS/Polaris');
  mkdirSync(dirname(main),{recursive:true});writeFileSync(main,'ordinary App outside resources');
  mutate(root);
  const result = spawnSync(process.execPath, [join(selectionRepo, 'scripts/verify-packaging.mjs'), 'inventory', '--label', label,
    '--root', root], { encoding: 'utf8' });
  return { code: result.status, output: result.stdout + result.stderr };
}
const cleaner = '_up_/resources/win/polaris-helper-setup.exe';

for (const label of ['macos-arm64', 'macos-x64']) {
  test(`actual ${label} inventory requires an exact InfoPlist member for every locale`, t => {
    const members = ['en', 'zh-Hans', 'zh-Hant', 'ru', 'fa'].map(locale => `${locale}.lproj/InfoPlist.strings`);
    const accepted = fixture(t, label, members);
    assert.equal(accepted.code, 0, accepted.output);
    assert.match(accepted.output, /macos-localized-info-plist:zh-Hant=1/);

    const rejected = fixture(t, label, members.map(member => member.replace('zh-Hant.lproj/', 'zh-SG.lproj/')));
    assert.equal(rejected.code, 1, rejected.output);
    assert.match(rejected.output, /macos-localized-info-plist:zh-Hant.*实为 0 份/);
    assert.match(rejected.output, /zh-SG\.lproj\/InfoPlist\.strings/);
  });
}

test('product configuration binds common resources and the Windows matrix leg', (t) => {
  const root = mkdtempSync(join(realpathSync(tmpdir()), 'polaris-windows-package-conf-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  copyPackagingSource(repo, root);
  mkdirSync(join(root, '.github/workflows'), { recursive: true });
  cpSync(join(repo, '.github/workflows/package.yml'), join(root, '.github/workflows/package.yml'));
  const config = join(root, 'app/product.json');
  const original = readFileSync(config, 'utf8');
  const template = JSON.parse(original);
  const resources = template.bundle.resources;
  const run = () => {
    const result = spawnSync(process.execPath, [join(root, 'scripts/verify-packaging.mjs'), 'confs'],
      { encoding: 'utf8', env: { ...process.env, PATH: '' } });
    assert.ifError(result.error);
    return { status: result.status, output: result.stdout + result.stderr };
  };
  const reject = (error) => {
    const result = run();
    assert.equal(result.status, 1, result.output);
    if (typeof error === 'string') assert.ok(result.output.includes(error), result.output);
    else assert.match(result.output, error);
  };
  assert.doesNotMatch(run().output, /产品资源缺少|公共资源缺少|单链接文件|core_dir/);
  const changed = (resources) => JSON.stringify({ ...template, bundle: { ...template.bundle, resources } });
  for (const entry of ['core-manifest.json', '../resources/dashboard/', '../resources/data/']) {
    writeFileSync(config, changed(resources.filter((name) => name !== entry)));
    reject("公共资源缺少 '" + entry + "'");
  }
  for (const entry of ['../resources/win/', '../resources/mac-x64/sing-box', '../resources/']) {
    writeFileSync(config, changed([...resources, entry]));
    reject(/公共 bundle\.resources 不得含平台内核/);
  }
  for (const entry of ['../resources/dashboard', '../resources/win/*', '../../outside', 'relative', 7]) {
    writeFileSync(config, changed([...resources, entry]));
    reject(/bundle\.resources 必须是显式且唯一的映射/);
  }
  writeFileSync(config, original);

  const workflow = join(root, '.github/workflows/package.yml');
  const matrix = readFileSync(workflow, 'utf8');
  const windowsCore = /"core_dir"\s*:\s*"win"/;
  assert.match(matrix, windowsCore);
  writeFileSync(workflow, matrix.replace(windowsCore, '"core_dir":"linux"'));
  reject(/matrix 腿 'windows' 的 core_dir 应为 'win'/);
  writeFileSync(workflow, matrix);
  if (process.platform !== 'win32') {
    truncateSync(config, 512 * 1024 ** 2 + 1);
    reject(/产品配置必须是大小受限的单链接文件/);
    writeFileSync(config, original);
  }
  const hardLink = join(root, 'hardlink');
  linkSync(config, hardLink);
  reject(/产品配置必须是大小受限的单链接文件/);
  if (process.platform !== 'win32') {
    rmSync(config);
    symlinkSync(hardLink, config);
    reject(/Non-regular release path: .*product\.json/);
    rmSync(config);
    renameSync(hardLink, config);
  } else {
    rmSync(hardLink);
  }
  const directory = join(root, 'app'), moved = join(root, 'redirected');
  renameSync(directory, moved);
  if (process.platform === 'win32') {
    symlinkSync(moved, directory, 'junction');
    reject(/Windows package configuration contains a reparse point: .*app/);
  } else {
    symlinkSync(moved, directory, 'dir');
    reject(/Linked release ancestor: .*app/);
  }
});

test('actual Windows inventory admits exactly the fixed cleaner artifact', (t) => {
  const r = fixture(t, 'windows', [cleaner]);
  assert.equal(r.code, 0, r.output);
  assert.match(r.output, /native-cleaner=1/);
});
test('actual Windows inventory requires the cleaner even when helper and service payload are present', (t) => {
  const r = fixture(t, 'windows');
  assert.equal(r.code, 1, r.output);
  assert.match(r.output, /native-cleaner.*恰 1 份.*实为 0 份/);
});
for (const member of ['_up_/resources/win/unknown.exe', '_up_/resources/win/polaris-helper-setup-backup.exe', '_up_/resources/win/nested/polaris-helper-setup.exe']) {
  test(`actual Windows inventory rejects extra executable: ${member}`, (t) => {
    const r = fixture(t, 'windows', [cleaner, member]);
    assert.equal(r.code, 1, r.output);
    assert.ok(r.output.includes(member), r.output);
    assert.match(r.output, /未登记/);
  });
}
test('renamed cleaner cannot satisfy its required inventory slot', (t) => {
  const r = fixture(t, 'windows', ['_up_/resources/win/polaris-helper-setup.EXE']);
  assert.equal(r.code, 1, r.output);
  assert.match(r.output, /native-cleaner.*实为 0 份/);
  assert.match(r.output, /未登记/);
});
test('Linux inventory remains valid without a Windows cleaner', (t) => {
  const r = fixture(t, 'linux');
  assert.equal(r.code, 0, r.output);
});
test('Windows cleaner never becomes an allowed Linux payload', (t) => {
  const r = fixture(t, 'linux', ['_up_/resources/linux/polaris-helper-setup.exe']);
  assert.equal(r.code, 1, r.output);
  assert.match(r.output, /未登记/);
});

function windowsPayloadFixture(t, options = {}) {
  const root = mkdtempSync(join(tmpdir(), 'polaris-cronet-payload-cli-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  cpSync(join(repo, 'scripts'), join(root, 'scripts'), { recursive: true, filter: (p) => !p.includes('node_modules') });
  mkdirSync(join(root, 'app'));
  const bytes = cronetFixture('win', options);
  const manifest = fixtureManifest(root, fixtureContract(bytes));
  writeFileSync(join(root, 'app/core-manifest.json'), JSON.stringify(manifest));
  const source = join(root, 'resources/win'), staging = join(root, 'staging/_up_/resources/win');
  mkdirSync(source, { recursive: true }); mkdirSync(staging, { recursive: true });
  for (const name of ['sing-box.exe', 'polaris-helper.exe', 'polaris-helper-setup.exe', 'libcronet.dll']) {
    const content = name === 'libcronet.dll' ? bytes : Buffer.from(name);
    writeFileSync(join(source, name), content); writeFileSync(join(staging, name), content);
  }
  const pin = name => { const value = readFileSync(join(source, name)); return { member: name, bytes: value.length, sha256: createHash('sha256').update(value).digest('hex') }; };
  const installation = JSON.stringify(selectedCoreManifest({ version: '1.0.0-fixture', platforms: { win: {
    providerFingerprint: 'a'.repeat(64), core: pin('sing-box.exe'), sidecar: pin('libcronet.dll'),
  } } }, 'win', '1.0.0-fixture', pin('polaris-helper.exe').sha256, pin('polaris-helper-setup.exe').sha256));
  for (const directory of [source, staging]) writeFileSync(join(directory, 'core-manifest.json'), installation);
  const run = () => { const result = spawnSync(process.execPath, [join(root, 'scripts/verify-packaging.mjs'), 'payload', '--label', 'windows', '--root', join(root, 'staging')], { encoding: 'utf8' }); return { code: result.status, output: result.stdout + result.stderr }; };
  return { root, source: join(source, 'libcronet.dll'), payload: join(staging, 'libcronet.dll'), bytes, run };
}

// Synthetic cores carry no consumed-release receipt, so the formal release gate always
// fails; the clean fixture must not produce any Cronet diagnostic before the fault.
test('actual Windows payload CLI closes same-size Cronet substitution', (t) => {
  const f = windowsPayloadFixture(t); let result = f.run(); assert.equal(result.code, 1, result.output);
  assert.match(result.output, /release artifact\/receipt mismatch/); assert.doesNotMatch(result.output, /Cronet source\/final/);
  const size = statSync(f.payload).size, changed = Buffer.from(f.bytes); changed[0x1200] ^= 1; writeFileSync(f.payload, changed);
  assert.equal(statSync(f.payload).size, size);
  result = f.run(); assert.equal(result.code, 1, result.output); assert.match(result.output, /final SHA-256/);
});

for (const fault of ['source replacement', 'symlink', 'symlink ancestor', 'wrong architecture', 'unknown dependency', 'missing exported function']) {
  test(`actual Windows payload CLI rejects ${fault}`, (t) => {
    const options = fault === 'wrong architecture' ? { machine: 0xaa64 } : fault === 'unknown dependency' ? { dependency: 'injected.dll' } : fault === 'missing exported function' ? { missingExport: 'Cronet_Engine_Create' } : {};
    const f = windowsPayloadFixture(t, options);
    if (fault === 'source replacement') { const changed = Buffer.from(f.bytes); changed[0x1200] ^= 1; writeFileSync(f.source, changed); writeFileSync(f.payload, changed); }
    if (fault === 'symlink') { rmSync(f.payload); symlinkSync(f.source, f.payload); }
    if (fault === 'symlink ancestor') {
      const directory = dirname(f.payload), original = `${directory}-original`;
      renameSync(directory, original);
      symlinkSync(original, directory, process.platform === 'win32' ? 'junction' : 'dir');
    }
    const result = f.run(); assert.equal(result.code, 1, result.output); assert.match(result.output, /Cronet source\/final/);
  });
}

// Pure identity regression, not a fake filesystem or a substitute for the real
// CLI cycle/alias fixtures below. Adjacent NTFS IDs can collide as Numbers.
test('inventory directory identity retains adjacent unsafe-integer IDs exactly', () => {
  const source = readFileSync(verifier, 'utf8');
  const start = source.indexOf('function inventoryDirectoryKey(');
  const end = source.indexOf('\nfunction walk2(', start);
  assert.ok(start >= 0 && end > start, 'use the actual inventory identity function');
  const identity = Function('InputError', `${source.slice(start, end)}; return inventoryDirectoryKey;`)(Error);
  const first = { dev: 7n, ino: 9007199254740992n };
  const next = { dev: 7n, ino: first.ino + 1n };
  assert.equal(Number(first.ino), Number(next.ino), 'the old Number identity collides');
  assert.notEqual(identity(first), identity(next));
  assert.equal(identity(first), identity({ ...first }));
  assert.notEqual(identity(first), identity({ ...first, dev: 8n }));
  for (const lossy of [{ ...first, dev: 7 }, { ...first, ino: Number(first.ino) }]) {
    assert.throws(() => identity(lossy), /exact bigint directory identity required/);
  }
});

// S02: complete valid fixture plus unseen members must never become a green inventory.
test('depth 25 hard-fails instead of silently discarding unregistered content', t => {
  const member = `${Array(25).fill('deep').join('/')}/unregistered.txt`;
  const r = fixture(t, 'windows', [cleaner, member]);
  assert.equal(r.code, 1, r.output);
  assert.match(r.output, /depth limit 24 exceeded/);
});
test('depth 24 is traversed and reported as an unregistered resource', t => {
  const member = `_up_/${Array(23).fill('deep').join('/')}/unregistered.txt`;
  const r = fixture(t, 'windows', [cleaner, member]);
  assert.equal(r.code, 1, r.output);
  assert.doesNotMatch(r.output, /depth limit/);
  assert.ok(r.output.includes(member), r.output);
});
test('symlink ancestor cycle hard-fails without hiding the loop', t => {
  const r = fixture(t, 'windows', [cleaner], root =>
    symlinkSync(root, join(root, 'loop'), process.platform === 'win32' ? 'junction' : 'dir'));
  assert.equal(r.code, 1, r.output);
  assert.match(r.output, /symlink cycle/);
});
test('separate directory aliases are enumerated rather than globally deduplicated', t => {
  let aliasedMembers;
  const r = fixture(t, 'windows', [cleaner], root => {
    const original = join(root, '_up_/resources/win');
    aliasedMembers = readdirSync(original, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile()).length;
    symlinkSync(original, join(root, '_up_/alias'), process.platform === 'win32' ? 'junction' : 'dir');
  });
  assert.equal(r.code, 1, r.output);
  // All aliased members, including the cleaner, must be counted. The diagnostic
  // prints only its first 60 paths, so a large legal inventory can hide its name.
  assert.equal(Number(/包内容白名单：(\d+) 个文件\*\*未登记/.exec(r.output)?.[1]), aliasedMembers, r.output);
  assert.match(r.output, /_up_\/alias\/core-manifest\.json/);
  assert.doesNotMatch(r.output, /实为 0 份/, 'the original directory must still satisfy every required member');
  assert.doesNotMatch(r.output, /symlink cycle/);
});

// G-R1: the real assets caller scans bundle/, including deep retained staging.
function linuxAssetFixture(t, extraDepth = 0) {
  const root = mkdtempSync(join(tmpdir(), 'polaris-linux-assets-depth-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const version = JSON.parse(readFileSync(join(repo, 'app/product.json'), 'utf8')).version;
  for (const name of assetNames(version, 'linux')) {
    const target = join(root, name.endsWith('.deb') ? 'deb' : 'appimage', name);
    mkdirSync(dirname(target), { recursive: true });
    if (extraDepth > 24) writeFileSync(target,'depth-only inert asset; walk must reject before object inspection');
    else writeFormalAssets(dirname(target), [name]);
  }
  for (const staging of [
    'deb/Polaris-package/data/usr/lib/Polaris/_up_/resources/dashboard/assets/main.js',
    'appimage/Polaris.AppDir/usr/lib/Polaris/_up_/resources/dashboard/assets/main.js',
  ]) {
    const target = join(root, staging);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, 'inert staging resource');
  }
  if (extraDepth) {
    const target = join(root, ...Array(extraDepth).fill('deep'), 'member.txt');
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, 'inert depth boundary member');
  }
  const result = spawnSync(process.execPath,
    [verifier, 'assets', '--label', 'linux', '--dir', root], { encoding: 'utf8' });
  return { code: result.status, output: result.stdout + result.stderr };
}
test('Linux assets gate accepts realistic deep deb and AppDir staging', { skip: process.platform !== 'linux' }, t => {
  const result = linuxAssetFixture(t);
  assert.equal(result.code, 0, result.output);
  assert.match(result.output, /verify-packaging assets/);
});
test('Linux assets gate visits its explicit depth 24 boundary', { skip: process.platform !== 'linux' }, t => {
  const result = linuxAssetFixture(t, 24);
  assert.equal(result.code, 0, result.output);
});
test('Linux assets gate still fails closed beyond its depth 24 budget', t => {
  const result = linuxAssetFixture(t, 25);
  assert.equal(result.code, 1, result.output);
  assert.match(result.output, /depth limit 24 exceeded/);
});


test('formal inventory requires exact archived legal paths and rejects temporary carrier relabels', t => {
  const missing = fixture(t, 'windows', [cleaner], root =>
    rmSync(join(root, '_up_/resources/win/core-release/TLS-DEPENDENCY-NOTICES.txt')));
  assert.equal(missing.code, 1, missing.output);
  assert.match(missing.output, /release-member:core-release\/TLS-DEPENDENCY-NOTICES\.txt.*实为 0 份/);
  for (const member of ['TLS-DEPENDENCY-NOTICES.txt', 'candidate-carrier.json']) {
    const extra = fixture(t, 'windows', [cleaner, `_up_/resources/win/${member}`]);
    assert.equal(extra.code, 1, extra.output);
    assert.match(extra.output, /未登记/);
    assert.ok(extra.output.includes(`_up_/resources/win/${member}`), extra.output);
  }
});

// Other conf checks require downloaded resources; these tests isolate only CI routing.
for (const label of ['linux','windows','macos-x64','macos-arm64']) test(`actual ${label} inventory rejects a Local App outside otherwise complete Formal resources`, t => {
  const r=fixture(t,label,label==='windows'?[cleaner]:[],root=>{
    const main=join(root,label==='linux'?'deb/usr/bin/polaris':label==='windows'?'polaris.exe':'macos/Polaris.app/Contents/MacOS/Polaris');
    mkdirSync(dirname(main),{recursive:true});writeFileSync(main,Buffer.concat([Buffer.alloc(65530),Buffer.from('POLARIS_SELECTION_LOCAL_DEVELOPMENT_V1')]));
  });
  assert.equal(r.code,1,r.output);assert.match(r.output,/LocalDevelopmentSelection executable/);
});
test('actual Linux release asset gate requires the directly installed DEB executable',
  { skip: process.platform !== 'linux' }, t => {
    const root = mkdtempSync(join(tmpdir(), 'polaris-deb-installed-executable-'));
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const version = JSON.parse(readFileSync(join(cleanRepo, 'app/product.json'))).version;
    const names = assetNames(version, 'linux');
    writeFormalAssets(root, names);
    const deb = join(root, names.find(name => name.endsWith('.deb')));
    const work = mkdtempSync(join(tmpdir(), 'polaris-deb-installed-tar-'));
    t.after(() => rmSync(work, { recursive: true, force: true }));
    writeFileSync(join(work, 'debian-binary'), '2.0\n');
    const control = 'Package: polaris-fixture\nVersion: 1.0\nArchitecture: amd64\nMaintainer: fixture\nDescription: inert artifact\n';
    writeFileSync(join(work, 'control.tar.gz'), fixtureTar([{ name: 'control', data: control }]));
    const main = 'usr/bin/polaris', other = 'opt/polaris/polaris';
    const ordinary = { data: 'inert App executable', mode: 0o755 };
    const helper = { name: 'usr/lib/Polaris/_up_/resources/linux/polaris-helper', data: 'inert Helper', mode: 0o755 };
    for (const [rows, error] of [
      [[{ name: main, ...ordinary }], null],
      [[{ name: other, ...ordinary }], /formal DEB missing \/usr\/bin\/polaris/],
      [[{ name: 'usr/bin/Polaris', ...ordinary }], /formal DEB missing \/usr\/bin\/polaris/],
      [[{ name: other, ...ordinary }, { name: main, type: 'SymbolicLink', linkpath: '../../' + other }],
        /must not be an archive link/],
      [[{ name: other, ...ordinary }, { name: main, type: 'Link', linkpath: other }],
        /must not be an archive link/],
      [[{ name: main, ...ordinary, mode: 0o644 }], /must be non-empty and executable/],
      [[{ name: main, ...ordinary, data: '' }], /must be non-empty and executable/],
    ]) {
      rmSync(deb);
      writeFileSync(join(work, 'data.tar.gz'), fixtureTar([...rows, helper]));
      execFileSync('ar', ['rcs', deb, 'debian-binary', 'control.tar.gz', 'data.tar.gz'], { cwd: work });
      const result = spawnSync(process.execPath, [verifier, 'assets', '--label', 'linux', '--dir', root],
        { encoding: 'utf8' });
      assert.ifError(result.error);
      const output = result.stdout + result.stderr;
      assert.equal(result.status, error ? 1 : 0, output);
      if (error) assert.match(output, error);
    }
  });

test('actual Linux assets entry rejects compressed Local App despite clean ROOT and recomputed whole-file SHA',{ skip: process.platform !== 'linux' },t=>{
  const root=mkdtempSync(join(tmpdir(),'local-object-assets-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
  const version=JSON.parse(readFileSync(join(cleanRepo,'app/product.json'))).version;
  const names=assetNames(version,'linux');writeFormalAssets(root,names);
  // Replace the actual App in a real deb, preserving complete inert Formal Helper resources.
  const deb = join(root, names.find(n => n.endsWith('.deb')));
  const stage = mkdtempSync(join(root, 'deb-mutation-'));
  try {
    execFileSync('dpkg-deb', ['--raw-extract', deb, stage]);
    writeFileSync(join(stage, 'usr/bin/polaris'), 'POLARIS_SELECTION_LOCAL_DEVELOPMENT_V1');
    execFileSync('dpkg-deb', ['--build', '--root-owner-group', stage, deb]);
  } finally {
    rmSync(stage, { recursive: true, force: true });
  }
  writeFileSync(join(root,'SHA256SUMS'),names.map(n=>createHash('sha256').update(readFileSync(join(root,n))).digest('hex')+'  '+n).join('\n')+'\n');
  const r=spawnSync(process.execPath,[verifier,'assets','--label','linux','--dir',root],{encoding:'utf8'});
  assert.equal(r.status,1,r.stdout+r.stderr);assert.match(r.stdout+r.stderr,/LocalDevelopmentSelection executable/);
});
