import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { ALL_PACKAGE_PLATFORMS, REGISTRY_ROOTS, classifyImpact, isScopeRegistered } from './classify-ci-impact.mjs';
import { createHash } from 'node:crypto';
import { formalReleaseFixture } from './lib/formal-package-fixtures.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const script = join(root, 'scripts/assert-pc-runtime-release.mjs');
function runPolicy(args = [], env = {}, policyScript = script) {
  return spawnSync(process.execPath, [policyScript, ...args], {
    cwd: root,
    encoding: 'utf8',
    env: { ...process.env, ...env },
  });
}

const manifestPath = 'app/core-manifest.json';
function requireUnobserved(policy, state = 'FORMAL_CONSUMER_SOURCE_ELIGIBLE') {
  assert.equal(policy.policyState, state);
  assert.equal(policy.publicationRequirements, 'existing-signed-release-dag');
  assert.equal(policy.nativeAcceptance, 'NotObserved');
  assert.equal(policy.deviceAcceptance, 'NotObserved');
}

test('arguments cannot bypass source checks or grant native clearance', () => {
  for (const args of [['--allow', '--skip'], ['--version', '999.999.999']]) {
    const result = runPolicy(args);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /PC_RUNTIME_RELEASE_BLOCKED.*no arguments/);
  }
});

test('the desktop policy selects every installer, its tests need no packaging', () => {
  const policy = classifyImpact(['scripts/assert-pc-runtime-release.mjs']);
  assert.deepEqual(policy.platforms, [...ALL_PACKAGE_PLATFORMS]);
  assert.equal(policy.android, false);
  const tests = classifyImpact(['scripts/assert-pc-runtime-release.test.mjs']);
  assert.equal(tests.hasPackage || tests.android, false);
});

test('native package inputs select the platforms that consume them', () => {
  const all = ALL_PACKAGE_PLATFORMS;
  const cases = [
    { platforms: all, android: true, paths: ['app/src/slint_host/actions.rs',
      'vendor/i-slint-renderer-skia/itemrenderer.rs', 'vendor/i-slint-core/Cargo.toml',
      'ui/slint/application-ui/src/lib.rs', 'ui/src/domain/flag-art.json', 'ui/src/domain/flag-regions.json'] },
    { platforms: all, android: false, paths: ['app/src/slint_desktop.rs',
      'assets/branding/tray/tray-star-filled.svg', 'scripts/prepare-core-identity.mjs'] },
    { platforms: ['windows'], android: false, paths: ['scripts/build-windows-nsis.mjs',
      'packaging/windows/installer-version.nsh'] },
    { platforms: [], android: true, paths: ['app/src/android_ui.rs'] },
    { platforms: [], android: false, paths: ['app/src/slint_ios.rs'] },
    { platforms: all, android: true, kernel: true, paths: ['scripts/native-payload-input.mjs', 'resources/data/geosite-cn.srs'] },
  ];
  for (const { paths, platforms, android, kernel = false } of cases) {
    for (const path of paths) {
      assert.ok(statSync(join(root, path)).isFile(), path);
      const actual = classifyImpact([path]);
      assert.deepEqual(actual.platforms, platforms, path);
      assert.equal(actual.android, android, path);
      assert.equal(actual.kernel, kernel, path);
      assert.deepEqual(actual.unregisteredScopes, [], path);
    }
  }
  const locales = ['ui/src/i18n/locales/en-US.json', 'ui/src/i18n/locales/auxiliary/ru.json'];
  assert.equal(classifyImpact(locales).localesOnly, true);
  assert.equal(classifyImpact([...locales, 'app/src/slint_desktop.rs']).localesOnly, false);
});

test('unregistered native input scopes select all release checks and are reported', () => {
  const scopes = [];
  for (const directory of [...REGISTRY_ROOTS, 'app/src/']) {
    for (const entry of readdirSync(join(root, directory), { withFileTypes: true })) {
      const path = directory + entry.name;
      if (path === 'app/src') continue;
      const linkedDirectory = entry.isSymbolicLink() &&
        statSync(join(root, path), { throwIfNoEntry: false })?.isDirectory();
      scopes.push(entry.isDirectory() || linkedDirectory ? path + '/' : path);
    }
  }
  assert.deepEqual(scopes.filter(scope => !isScopeRegistered(scope)).sort(), []);
  for (const prefix of ['crates/', 'app/src/', 'resources/', 'vendor/']) {
    const scope = prefix + '__unregistered_scope__/';
    const actual = classifyImpact([scope + 'input.rs']);
    assert.deepEqual(actual.unregisteredScopes, [scope]);
    assert.deepEqual(actual.platforms, ALL_PACKAGE_PLATFORMS);
    assert.ok(actual.android && actual.kernel && actual.preflight && actual.hasPackage);
  }
});

test('actual production CLI admits only the selected formal contract without runtime clearance', () => {
  const manifest = JSON.parse(readFileSync(join(root, manifestPath)));
  const contract = JSON.parse(readFileSync(join(root, manifest.desktopRelease.contractPath)));
  for (const env of [{}, { POLARIS_SKIP_PC_RUNTIME_RELEASE_GATE: '1' },
    { POLARIS_ALLOW_PC_RUNTIME_RELEASE: '1', PC_RUNTIME_RELEASE_READY: 'true' },
    { HELPER_STOP_ACK: 'stopped', PC_OWNER_STATE: 'NoOwner', GITHUB_REF_NAME: 'v999.999.999' }]) {
    const result = runPolicy([], env);
    if (contract.sourceKind === 'development') {
      assert.equal(result.status, 1);
      assert.match(result.stderr, /requires a published Core Release/);
      continue;
    }
    assert.equal(result.status, 0, result.stderr);
    const policy = JSON.parse(result.stdout);
    requireUnobserved(policy, 'FORMAL_CONSUMER_SOURCE_ELIGIBLE');
    assert.equal(policy.contractSha256, manifest.desktopRelease.contractSha256);
    assert.equal(policy.sourceCommit, contract.sourceCommit);
  }
});

function formalPolicyFixture(t) {
  const directory = mkdtempSync(join(tmpdir(), 'formal-source-publication-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const paths = ['scripts/assert-pc-runtime-release.mjs', 'scripts/desktop-core/source-graph.mjs',
    'scripts/desktop-core/release-consumer.mjs', 'scripts/desktop-core/upstream-release.mjs', 'scripts/lib/polaris-version.json',
    'scripts/desktop-core/local-development.mjs', 'scripts/desktop-core/development-artifacts.mjs', 'scripts/lib/zip-archive.mjs',
    'scripts/lib/core-identity.mjs', 'scripts/lib/cronet-payload.mjs', manifestPath,
    'scripts/desktop-core/release-contract.json'];
  const files = new Map(paths.map(path => [path, readFileSync(join(root, path))]));
  // The checked-in lock can now be a development input. Keep the positive
  // publication cases on the same synthetic Release as the desktop consumer.
  const raw = JSON.stringify(formalReleaseFixture().contract);
  const manifest = JSON.parse(files.get(manifestPath));
  files.set(manifest.desktopRelease.contractPath, Buffer.from(raw));
  manifest.desktopRelease.contractSha256 = createHash('sha256').update(raw).digest('hex');
  files.set(manifestPath, Buffer.from(JSON.stringify(manifest)));
  const reset = () => { for (const [path, bytes] of files) {
    mkdirSync(dirname(join(directory, path)), { recursive: true });
    writeFileSync(join(directory, path), bytes);
  } };
  reset();
  return { directory, files, reset, run: env => runPolicy([], env, join(directory, 'scripts/assert-pc-runtime-release.mjs')) };
}

test('copied release adapter requires its shared grammar with no missing-file fallback', t => {
  const f = formalPolicyFixture(t);
  rmSync(join(f.directory, 'scripts/lib/polaris-version.json'));
  const result = f.run({});
  assert.equal(result.status, 1);
  assert.match(result.stderr, /ENOENT/);
  assert.match(result.stderr, /polaris-version\.json/);
});

test('formal publication source admission uses the exact strict selected contract', t => {
  const f = formalPolicyFixture(t), manifest = JSON.parse(f.files.get(manifestPath));
  const contract = JSON.parse(f.files.get('scripts/desktop-core/release-contract.json'));
  const result = f.run({});
  assert.equal(result.status, 0, result.stderr);
  const policy = JSON.parse(result.stdout);
  requireUnobserved(policy, 'FORMAL_CONSUMER_SOURCE_ELIGIBLE');
  assert.equal(policy.contractSha256, manifest.desktopRelease.contractSha256);
  for (const key of ['sourceCommit', 'sourceTree', 'tagObject', 'releaseId']) assert.equal(policy[key], contract[key]);
  assert.equal(Object.hasOwn(policy, 'reviewedCandidate'), false, 'internal review identity is not a publication input');
  assert.equal(Object.hasOwn(policy, 'AppAccepted'), false, 'no new acceptance receipt is manufactured');
  const path = 'scripts/desktop-core/release-contract.json';
  f.reset(); rmSync(join(f.directory, path));
  assert.equal(f.run({}).status, 1, path);
  f.reset(); writeFileSync(join(f.directory, path), Buffer.concat([f.files.get(path), Buffer.from(' ')]));
  assert.equal(f.run({}).status, 1, path);
});

test('formal source gate rejects malformed, aliased and extended selections', t => {
  const f = formalPolicyFixture(t);
  const base = JSON.parse(f.files.get(manifestPath));
  for (const mutate of [
    m => { m.desktopRelease = null; }, m => { m.desktopRelease = {}; },
    m => { m.desktopRelease.contractPath = 'scripts/desktop-core/pending-release-contract.json'; },
    m => { m.desktopRelease.contractSha256 = '0'.repeat(64); },
    m => { m.desktopRelease.sourceCommit = '0'.repeat(40); },
    m => { m.desktopRelease.librarySha256 = { linux: '0'.repeat(64) }; },
    m => { m.desktopRelease.AppAccepted = true; },
  ]) {
    f.reset(); const changed = structuredClone(base); mutate(changed);
    writeFileSync(join(f.directory, manifestPath), JSON.stringify(changed));
    const result = f.run({ POLARIS_ALLOW_PC_RUNTIME_RELEASE: '1', PC_RUNTIME_RELEASE_READY: 'true',
      POLARIS_SKIP_PC_RUNTIME_RELEASE_GATE: '1', HELPER_STOP_ACK: 'stopped', PC_OWNER_STATE: 'NoOwner' });
    assert.equal(result.status, 1, `${mutate}: ${result.stderr}`);
    assert.match(result.stderr, /PC_RUNTIME_RELEASE_BLOCKED/);
  }
});

test('formal contract selection is the exact selected byte hash', t => {
  const f = formalPolicyFixture(t), contractPath = 'scripts/desktop-core/release-contract.json';
  const hash = bytes => createHash('sha256').update(bytes).digest('hex');
  const manifest = JSON.parse(f.files.get(manifestPath));
  const contract = JSON.parse(f.files.get(contractPath));
  // Formatting is not an independent approval identity: the selected byte hash is authoritative.
  const raw = Buffer.from(JSON.stringify(contract) + '\n');
  manifest.desktopRelease.contractSha256 = hash(raw);
  writeFileSync(join(f.directory, contractPath), raw);
  writeFileSync(join(f.directory, manifestPath), JSON.stringify(manifest));
  assert.equal(f.run({}).status, 0);
});
