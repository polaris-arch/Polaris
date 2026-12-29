// Deliberately synthetic contract fixtures. Never publication or smoke evidence.
import assert from 'node:assert/strict';
import test from 'node:test';
import { execFileSync } from 'node:child_process';
import { dirname } from 'node:path';
import { cronetFixture } from '../lib/cronet-payload.test.mjs';
import { fixtureTar, fixtureZip, formalReleaseFixture as fixture } from '../lib/formal-package-fixtures.mjs';
import fs, { mkdtempSync, writeFileSync, rmSync, mkdirSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { nativeReleaseGoVersion } from '../native-payload-input.mjs';
import { digest, desktopSourceGoVersion } from './source-graph.mjs';
import { consumeRelease, verifyPackagedRelease, RELEASE_TARGETS, validateReleaseContract, releasePayloadMembers, publicBytes, verifyReleaseCore, releaseInstallationContract, UPSTREAM_INSTALLATION_DOMAIN } from './release-consumer.mjs';
import { selectedCoreManifest } from '../lib/core-identity.mjs';
import { upstreamMetadata, upstreamPayloadPins, contractPublicAssets, developmentIndex } from './upstream-release.mjs';
import { coreSourcePolicy, libboxTags, readReleaseIndex, renderNotice } from './import-release.mjs';
import { developmentArchive, developmentArtifactName, developmentRows } from './development-artifacts.mjs';

test('Core import records only the declared hot DNS fields in its pinned source', () => {
  const old = { goVersion: '1.27.4' };
  const field = 'add("dns.rules", "predefined-neighbor-server-v1", "LOCAL_REPLACE", "single-neighbor-snapshot")';
  assert.deepEqual(coreSourcePolicy('1.27.4', ''), old);
  assert.deepEqual(coreSourcePolicy('1.27.4', `\t// ${field}`), old);
  assert.deepEqual(coreSourcePolicy('1.27.4', `/*\n${field}\n*/`), old);
  assert.deepEqual(coreSourcePolicy('1.27.4', field.replace('dns.rules', 'route.rules')), old);
  assert.deepEqual(coreSourcePolicy('1.27.4', field.replace('LOCAL_REPLACE', 'PENDING_ADAPTER')), old);
  assert.deepEqual(coreSourcePolicy('1.27.4', `\t${field}\n`),
    { ...old, runtimeCapabilities: ['predefined-neighbor-server-v1'] });
  const proxy = 'add("dns.proxy_ipv4_only", "tun-proxy-ipv4-only-v1", "LOCAL_REPLACE", "tun-dns-only")';
  const fallback = 'add("dns.rules", "tun-encrypted-dns-fallback-v1", "LOCAL_REPLACE", "physical-bootstrap", "route-scoped-address-fallback")';
  const existing = { ...old, runtimeCapabilities: ['predefined-neighbor-server-v1', 'tun-proxy-ipv4-only-v1'] };
  assert.deepEqual(coreSourcePolicy('1.27.4', `${field}\n\t${proxy}`), existing);
  assert.deepEqual(coreSourcePolicy('1.27.4', `${field}\n\t${proxy}\n\t// ${fallback}`), existing);
  assert.deepEqual(coreSourcePolicy('1.27.4', fallback.replace('dns.rules', 'route.rules')), old);
  assert.deepEqual(coreSourcePolicy('1.27.4', fallback.replace('LOCAL_REPLACE', 'PENDING_ADAPTER')), old);
  assert.deepEqual(coreSourcePolicy('1.27.4', `${field}\n\t${proxy}\n\t${fallback}`),
    { ...old, runtimeCapabilities: [...existing.runtimeCapabilities, 'tun-encrypted-dns-fallback-v1'] });
});
test('mobile import reads every libbox tag group in source order and refuses non-literal tags', () => {
  const source = '\tsharedTags = append(sharedTags, "with_a", "with_b")\n\t// sharedTags = append(sharedTags, "old")\n'
    + '\tdarwinTags = append(darwinTags, "with_c")\n\tsharedTags = append(sharedTags, "with_d")\n';
  assert.deepEqual(libboxTags(source, 'sharedTags'), ['with_a', 'with_b', 'with_d']);
  assert.throws(() => libboxTags(source, 'notMemcTags'), /notMemcTags missing/);
  assert.throws(() => libboxTags('\tsharedTags = append(sharedTags, extra...)\n', 'sharedTags'), SyntaxError);
});
test('NOTICE links the upstream baseline of formal, revision and development Core versions', () => {
  const notice = readFileSync(new URL('../../NOTICE', import.meta.url), 'utf8');
  for (const [version, baseline] of [['1.15.0-polaris-beta.1', '1.15.0-beta.1'],
    ['1.15.0-polaris-beta.1.dev.1', '1.15.0-beta.1'], ['1.15.0-polaris-alpha.16.18', '1.15.0-alpha.16']]) {
    const links = renderNotice(notice, fixture(version).contract, { version }, hash).split('\n')
      .filter((line) => line.includes('上游基线源码'));
    assert.equal(links.length, 2);
    assert(links.every((line) => line.endsWith(`/SagerNet/sing-box/tree/v${baseline}`)));
  }
});
const { sourceCommit: commit, sourceTree: tree } = fixture().contract;
const hash = 'a'.repeat(64);

test('development acquisition uses an original artifact attempt of a failed Actions run', async () => {
  const version = '1.15.0-polaris-beta.1.dev.2', repoId = 1421657509, runId = 50, artifactId = 60;
  const repository = 'polaris-arch/sing-box-polaris';
  const row = fixture(version).contract.platforms.win;
  const { name } = row.archive;
  const archive = fixtureZip([{ name: `${row.id}/sing-box.exe`, data: Buffer.from('Core'), method: 8 }]);
  delete row.releaseAsset;
  delete row.archive.releaseName;
  Object.assign(row.archive, { bytes: archive.length, sha256: digest(archive) });
  row.finalPackageCronetSmoke = null;
  row.buildGraph.settings = { 'vcs.revision': commit, 'vcs.modified': 'false', GOOS: 'windows', GOARCH: 'amd64', CGO_ENABLED: '0' };
  const manifest = { schema: 'polaris-upstream-candidate-files-v1', repository, repositoryId: repoId,
    sourceCommit: commit, sourceTree: tree, workflowRunId: String(runId), workflowAttempt: '1', job: 'build_windows',
    matrixKey: 'build_windows-0', signatureState: 'unsigned-candidate', releasePublication: false, runtimeAcceptance: false,
    files: [{ path: name, bytes: archive.length, sha256: digest(archive) }] };
  const zip = fixtureZip([
    { name, data: archive, method: 8 },
    { name: `native-row-${row.id}.json`, data: Buffer.from(JSON.stringify(row)), method: 8 },
    { name: 'polaris-candidate-manifest-build_windows-build_windows-0.json', data: Buffer.from(JSON.stringify(manifest)), method: 8 },
  ]);
  const source = { sourceCommit: commit, sourceTree: tree, version };
  const targets = { win: RELEASE_TARGETS.win };
  const workflowRun = { id: runId, repository: { id: repoId, private: false }, head_repository: { id: repoId }, path: '.github/workflows/build.yml',
    event: 'workflow_dispatch', head_sha: commit, head_branch: 'dev', run_attempt: 8, conclusion: 'failure' };
  const artifact = { id: artifactId, name: 'binary-windows_amd64', digest: `sha256:${digest(zip)}`, size_in_bytes: zip.length,
    created_at: '2026-12-16T17:41:30Z', expired: false,
    workflow_run: { id: runId, head_sha: commit, repository_id: repoId, head_repository_id: repoId } };
  const endpoint = `actions/runs/${runId}`, zipPath = `actions/artifacts/${artifactId}/zip`;
  const responses = new Map([
    [`actions/runs/${runId - 1}`, { ...workflowRun, id: runId - 1, head_sha: '0'.repeat(40) }],
    [endpoint, workflowRun], [`${endpoint}/artifacts?per_page=100`, [{ artifacts: [artifact] }]],
  ]);
  const request = async (path, options) => {
    if (path !== zipPath) return Buffer.from(JSON.stringify(responses.get(path)));
    assert.equal(options.limit, zip.length);
    assert.ok(options.timeout > 6 * 60_000);
    return zip;
  };
  const { win } = await developmentRows([runId - 1, runId], source, targets, request);
  assert.deepEqual(win, { ...row, actionsArtifact: { id: artifactId, runId, runAttempt: 1, name: artifact.name, sha256: digest(zip), bytes: zip.length } });
  assert.deepEqual(await developmentArchive(win, request), archive);
  await assert.rejects(developmentArchive({ ...win, archive: { ...win.archive, sha256: hash } }, request), /native archive bytes differ/);
  await assert.rejects(developmentArchive({ ...win, actionsArtifact: { ...win.actionsArtifact, sha256: hash } }, request), /Actions ZIP bytes differ/);
  artifact.workflow_run.head_sha = '0'.repeat(40);
  await assert.rejects(developmentRows([runId], source, targets, request), /artifact origin differs/);
});

function installationFixture(t, contract = fixture().contract) {
  const root = mkdtempSync(join(tmpdir(), 'upstream-installation-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, 'scripts/desktop-core'), { recursive: true });
  const raw = Buffer.from(JSON.stringify(contract) + '\n');
  writeFileSync(join(root, 'scripts/desktop-core/release-contract.json'), raw);
  const manifest = { desktopRelease: { schema: 'polaris-app-release-selection-v1',
    contractPath: 'scripts/desktop-core/release-contract.json', contractSha256: digest(raw) } };
  return { root, raw, manifest, contract };
}

test('formal upstream installation derives a separate exact-contract identity without rewriting producer evidence', t => {
  const f = installationFixture(t), before = JSON.stringify(f.contract);
  const installed = releaseInstallationContract(f.root, f.manifest);
  const expected = digest(Buffer.concat([Buffer.from(UPSTREAM_INSTALLATION_DOMAIN), f.raw]));
  assert.notEqual(expected, digest(f.raw), 'temporary candidate digest is a different domain');
  for (const key of Object.keys(RELEASE_TARGETS)) {
    assert.equal(installed.platforms[key].providerFingerprint, expected);
    assert.deepEqual(installed.platforms[key].core, f.contract.platforms[key].core);
    assert.equal(selectedCoreManifest(installed, key, '1.0.0').core.helperSha256, null);
    assert.equal(f.contract.platforms[key].providerFingerprint, undefined);
  }
  assert.equal(JSON.stringify(f.contract), before);
  assert.deepEqual(readFileSync(join(f.root, f.manifest.desktopRelease.contractPath)), f.raw);
  writeFileSync(join(f.root, f.manifest.desktopRelease.contractPath), Buffer.concat([f.raw, Buffer.from(' ')]));
  assert.throws(() => releaseInstallationContract(f.root, f.manifest), /SHA differs/);
});
test('formal installation refuses a non-canonical contract path and copied provider labels', t => {
  const f = installationFixture(t);
  const pending = structuredClone(f.manifest);
  pending.desktopRelease.contractPath = 'scripts/desktop-core/pending-release-contract.json';
  writeFileSync(join(f.root, pending.desktopRelease.contractPath), f.raw);
  assert.throws(() => releaseInstallationContract(f.root, pending), /selection incomplete/);
  for (const name of ['providerFingerprint', 'providerIdentity']) {
    const bad = structuredClone(f.contract); bad.platforms.linux[name] = 'a'.repeat(64);
    const copy = installationFixture(t, bad);
    assert.throws(() => releaseInstallationContract(copy.root, copy.manifest), /unverified producer/);
  }
  const changed = structuredClone(f.contract); changed.producer.runAttempt++;
  const copy = installationFixture(t, changed);
  assert.notEqual(releaseInstallationContract(copy.root, copy.manifest).platforms.linux.providerFingerprint,
    releaseInstallationContract(f.root, f.manifest).platforms.linux.providerFingerprint);
});
test('upstream native contract keeps actual empty BuildID and unchanged native archive', () => {
  const { contract } = fixture();
  assert.equal(validateReleaseContract(contract), contract);
  assert.equal(contractPublicAssets(contract).length, 4);
  assert.ok(!releasePayloadMembers(contract, 'linux').includes(`core-release/source/${contract.sourceArchive.name}`));
  assert.equal(upstreamPayloadPins(contract, contract.platforms.linux)['licenses/LICENSE'], digest('LICENSE'));
});
test('repository, archive, legal and recipe facts cannot be fabricated by relabeling', () => {
  const changes = [
    (c) => { c.repositoryId = 1407705262; },
    (c) => { c.platforms.linux.variant.libc = 'musl'; },
    (c) => { c.platforms.linux.archive.root = 'polaris-box-legacy'; },
    (c) => { c.platforms.linux.tags = 'with_gvisor'; },
    (c) => { c.sourceArchive.url = c.sourceArchive.url.replace('sing-box-polaris', 'polaris-box'); },
    (c) => { c.legalFiles[0].content += 'changed'; },
  ];
  for (const change of changes) { const { contract } = fixture(); change(contract); assert.throws(() => validateReleaseContract(contract)); }
});
test('credential scope never covers query-string API requests', async () => {
  const seen = [], fetch = async (url, options) => { seen.push(options.headers.Authorization); return new Response('ok'); };
  const options = { repository: 'polaris-arch/sing-box-polaris', fetch, env: { GITHUB_ACTIONS: 'true', POLARIS_RELEASE_API_TOKEN: 'fixture' } };
  for (const url of [
    `https://api.github.com/repos/polaris-arch/sing-box-polaris/git/trees/${tree}?recursive=1`,
    `https://api.github.com/repos/polaris-arch/polaris-box/git/trees/${tree}?recursive=1`,
    `https://api.github.com/repos/polaris-arch/sing-box-polaris/git/trees/${tree}?recursive=1&x=1`,
    'https://api.github.com/repos/polaris-arch/sing-box-polaris?recursive=1',
  ]) await publicBytes(url, 10, false, options);
  assert.deepEqual(seen, [undefined, undefined, undefined, undefined]);
});
test('actual raw BuildInfo cannot be replaced by matching normalized fields', () => {
  const { contract } = fixture(), row = contract.platforms.linux;
  const bytes = Buffer.alloc(64); Buffer.from([127, 69, 76, 70, 2, 1]).copy(bytes); bytes.writeUInt16LE(62, 18);
  row.core = { ...row.core, bytes: bytes.length, sha256: digest(bytes) };
  row.buildGraph.settings = { GOOS: 'linux', GOARCH: 'amd64', CGO_ENABLED: '0', '-trimpath': 'true', '-tags': row.tags };
  const raw = `original-path: go1.26.8\n\tpath\tgithub.com/sagernet/sing-box/cmd/sing-box\n\tmod\tgithub.com/sagernet/sing-box\t(devel)\n`
    + '\tdep\texample.invalid/fixture\tv1.0.0\th1:YQ=\n\tdep\tgithub.com/sagernet/sing-tun\tv1.0.0\n\t=>\t./third_party/sing-tun\t(devel)\n'
    + Object.entries(row.buildGraph.settings).map(([k,v]) => `\tbuild\t${k}=${v}\n`).join('');
  row.rawBuildInfo = raw;
  const root = mkdtempSync(join(tmpdir(), 'upstream-buildinfo-fixture-')), path = join(root, 'sing-box');
  writeFileSync(path, bytes);
  const run = (actual, buildID = '') => (command, args) => args[0] === 'version' ? actual : buildID;
  try {
    verifyReleaseCore(path, row, 'linux', run(raw.replace('original-path:', 'actual-local-path:')));
    // Same parsed settings but an extra raw line must not disappear in normalization.
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw + '\tignored\textra\n')), /raw BuildInfo/);
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw, 'invented-build-id')), /BuildID/);
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw.replace('go1.26.8', 'go1.25.5'))), /Go version/);
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw + '\tbuild\tGOOS=linux\n')), /Duplicate/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
test('actual desktop toolchain-selection entry reads the selected release contract', () => {
  const { contract } = fixture(), root = mkdtempSync(join(tmpdir(), 'upstream-go-selection-'));
  const bytes = JSON.stringify(contract) + '\n';
  const selection = { schema: 'polaris-app-release-selection-v1', contractPath: 'scripts/desktop-core/release-contract.json',
    contractSha256: digest(bytes) };
  try {
    mkdirSync(join(root, 'scripts/desktop-core'), { recursive: true });
    writeFileSync(join(root, selection.contractPath), bytes);
    assert.equal(desktopSourceGoVersion(root, { desktopRelease: selection }), '1.26.8');
    const actualRoot = fileURLToPath(new URL('../../', import.meta.url));
    const selectedManifest = JSON.parse(readFileSync(join(actualRoot, 'app/core-manifest.json')));
    const selectedContract = JSON.parse(readFileSync(join(actualRoot, selectedManifest.desktopRelease.contractPath)));
    assert.equal(desktopSourceGoVersion(actualRoot, selectedManifest), selectedContract.sourcePolicy.goVersion);
    contract.platforms.win.goVersion = 'go1.25.5';
    const changed = JSON.stringify(contract); selection.contractSha256 = digest(changed);
    writeFileSync(join(root, selection.contractPath), changed);
    assert.throws(() => desktopSourceGoVersion(root, { desktopRelease: selection }), /toolchain/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
test('Polaris branded release version is preserved in every original native recipe', () => {
  const { contract } = fixture();
  validateReleaseContract(contract);
  assert.equal(contract.tag, 'v1.15.0-polaris-alpha.12');
  for (const [key, target] of Object.entries(RELEASE_TARGETS)) {
    assert.equal(contract.platforms[key].archive.root, `sing-box-1.15.0-polaris-alpha.12-${target.os}-${target.arch}`);
    assert.equal(contract.platforms[key].core.member, target.os === 'windows' ? 'sing-box.exe' : 'sing-box');
  }
  for (const version of ['1.15.0-alpha.12', '1.15.0-alpha.12.polaris.1', '1.15.0-polaris-alpha.012', '1.15.0-extended-alpha.12']) {
    const changed = structuredClone(contract); changed.version = version; changed.tag = `v${version}`;
    assert.throws(() => validateReleaseContract(changed), /identity/);
  }
});
// These remain deliberately synthetic bytes. The real b024 source coordinates
// exercise admission policy, never claim publication or successful native output.
function utlsFixture() {
  const { contract } = fixture();
  contract.sourceCommit = 'b0247cc930bc892a0ea03138906b548b6e84ac50';
  contract.sourceTree = 'b4b670f51d1c48b3c0be9ab882152e3f25a5d9b4';
  contract.producer.workflowCommit = contract.sourceCommit;
  for (const row of Object.values(contract.platforms)) {
    row.sourceCommit = contract.sourceCommit; row.sourceTree = contract.sourceTree;
    row.goVersion = 'go1.27.2'; row.rawBuildInfo = 'fixture: go1.27.2\n';
    row.finalPackageCronetSmoke.go = 'go1.27.2';
  }
  return contract;
}
// Test-only facts. No real candidate/release/asset is selected by these values.
function reviewedFixture() {
  const contract = utlsFixture();
  contract.sourceCommit = '1'.repeat(40); contract.sourceTree = '2'.repeat(40);
  contract.producer.workflowCommit = contract.sourceCommit;
  contract.sourcePolicy = { schema: 'polaris-reviewed-kernel-source-v4',
    sourceCommit: contract.sourceCommit, sourceTree: contract.sourceTree,
    goDirective: '1.27.0', goVersion: '1.27.2', toolchain: 'go1.27.2',
    goModSha256: hash, goSumSha256: hash,
    metacubex: { module: 'github.com/metacubex/utls', version: 'v1.8.8',
      replacementPath: './third_party/metacubex-utls', replacementTree: '3'.repeat(40), replacementFileCount: 355,
      bindingPath: 'release/dependency-sources/metacubex-utls-replacement.json', bindingSha256: '4'.repeat(64),
      patchPath: 'release/dependency-sources/metacubex-utls-reality-alpn.patch', patchSha256: '5'.repeat(64),
      upstreamCommit: '6'.repeat(40), upstreamH1: 'h1:' + 'A'.repeat(43) + '=', upstreamZipSha256: '7'.repeat(64) } };
  const directories = {
    'github.com/sagernet/sing-tun': 'sing-tun', 'github.com/sagernet/tailscale': 'tailscale',
    'github.com/metacubex/utls': 'metacubex-utls', 'github.com/sagernet/cronet-go': 'cronet-go',
    'github.com/sagernet/fswatch': 'fswatch', 'github.com/sagernet/sing': 'sing',
    'github.com/sagernet/sing-quic': 'sing-quic', 'github.com/sagernet/wireguard-go': 'wireguard-go',
    'github.com/database64128/tfo-go/v2': 'tfo-go', 'github.com/sagernet/sing-vmess': 'sing-vmess',
    'github.com/libp2p/go-nat': 'go-nat',
  };
  contract.sourcePolicy.vendors = Object.fromEntries(Object.entries(directories).map(([name, directory], index) => [name,
    name === contract.sourcePolicy.metacubex.module
      ? Object.fromEntries(['version', 'replacementPath', 'replacementTree', 'replacementFileCount']
        .map(key => [key, contract.sourcePolicy.metacubex[key]]))
      : { version: 'v0.0.0-fixture', replacementPath: `./third_party/${directory}`,
        replacementTree: (index + 1).toString(16).repeat(40), replacementFileCount: index + 1 }]));
  for (const row of Object.values(contract.platforms)) {
    row.sourceCommit = contract.sourceCommit; row.sourceTree = contract.sourceTree;
    row.sourceIdentity.replacements = Object.entries(contract.sourcePolicy.vendors).map(([module, pin]) =>
      ({ module, path: pin.replacementPath, tree: pin.replacementTree }));
    row.buildGraph.localReplacements = Object.entries(contract.sourcePolicy.vendors).map(([module, pin]) =>
      ({ module, version: pin.version, h1: '', replacement: { module: pin.replacementPath, version: '(devel)', h1: '' } }));
  }
  return contract;
}
test('actual Go1.27.2 BuildInfo preserves real local devel identity with no invented h1', () => {
  const contract = reviewedFixture(), row = contract.platforms.linux;
  const bytes = Buffer.alloc(64); Buffer.from([127, 69, 76, 70, 2, 1]).copy(bytes); bytes.writeUInt16LE(62, 18);
  row.core = { ...row.core, bytes: bytes.length, sha256: digest(bytes) };
  row.buildGraph.settings = { GOOS: 'linux', GOARCH: 'amd64', CGO_ENABLED: '0', '-trimpath': 'true', '-tags': row.tags };
  const raw = 'fixture-path: go1.27.2\n\tpath\tgithub.com/sagernet/sing-box/cmd/sing-box\n\tmod\tgithub.com/sagernet/sing-box\t(devel)\n'
    + '\tdep\texample.invalid/fixture\tv1.0.0\th1:YQ=\n'
    + row.buildGraph.localReplacements.map(m => `\tdep\t${m.module}\t${m.version}\n\t=>\t${m.replacement.module}\t(devel)\n`).join('')
    + Object.entries(row.buildGraph.settings).map(([k, v]) => `\tbuild\t${k}=${v}\n`).join('');
  row.rawBuildInfo = raw;
  const root = mkdtempSync(join(tmpdir(), 'reviewed-buildinfo-')), path = join(root, 'sing-box'); writeFileSync(path, bytes);
  const run = text => (command, args) => args[0] === 'version' ? text : '';
  try {
    verifyReleaseCore(path, row, 'linux', run(raw), 'linux', undefined, contract);
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw.replace('go1.27.2', 'go1.25.5')), 'linux', undefined, contract), /Go version/);
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw.replace(': go1.27.2', ': prefixgo1.27.2')), 'linux', undefined, contract), /Go version/);
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw.replace('./third_party/metacubex-utls', './outside')), 'linux', undefined, contract), /BuildInfo|graph/);
    const mismatched = structuredClone(contract); mismatched.sourceTree = '0'.repeat(40);
    assert.throws(() => verifyReleaseCore(path, row, 'linux', run(raw), 'linux', undefined, mismatched), /source pair/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
test('reviewed v4 eleven inert BuildInfo matches all linked vendors on all four desktop targets', () => {
  const contract = reviewedFixture(), root = mkdtempSync(join(tmpdir(), 'reviewed-vendor-buildinfo-'));
  try {
    for (const [key, row] of Object.entries(contract.platforms)) {
      const target = RELEASE_TARGETS[key], bytes = Buffer.alloc(256), path = join(root, key);
      if (key === 'mac-arm64') row.signatureObservation = { state: 'signed', cdHash: '4'.repeat(40), trustValidated: false };
      if (key === 'linux') { bytes.set([127,69,76,70,2,1]); bytes.writeUInt16LE(62,18); }
      else if (key === 'win') { bytes.write('MZ'); bytes.writeUInt32LE(128,60); bytes.write('PE\0\0',128); bytes.writeUInt16LE(0x8664,132); }
      else { bytes.writeUInt32LE(0xfeedfacf); bytes.writeUInt32LE(key === 'mac-x64' ? 0x1000007 : 0x100000c,4); }
      row.core = { ...row.core, bytes: bytes.length, sha256: digest(bytes) };
      writeFileSync(path, bytes);
      row.buildGraph.settings = { GOOS: target.os, GOARCH: target.arch, CGO_ENABLED: target.cgo, '-trimpath': 'true', '-tags': row.tags };
      const raw = `fixture: ${row.goVersion}\n\tpath\tgithub.com/sagernet/sing-box/cmd/sing-box\n\tmod\tgithub.com/sagernet/sing-box\t(devel)\n`
        + row.buildGraph.normalModules.map(m => `\tdep\t${m.module}\t${m.version}\t${m.h1}\n`).join('')
        + row.buildGraph.localReplacements.map(m => `\tdep\t${m.module}\t${m.version}\n\t=>\t${m.replacement.module}\t(devel)\n`).join('')
        + Object.entries(row.buildGraph.settings).map(([k,v]) => `\tbuild\t${k}=${v}\n`).join('');
      row.rawBuildInfo = raw;
      const run = text => (command, args) => { assert.equal(command, 'go');
        assert.ok(args[0] === 'version' || args[0] === 'tool' && args[1] === 'buildid');
        return args[0] === 'version' ? text : row.buildID; };
      assert.deepEqual(verifyReleaseCore(path, row, key, run(raw), 'linux', undefined, contract), row.buildGraph);
      for (const local of row.buildGraph.localReplacements) {
        const line = `\tdep\t${local.module}\t${local.version}\n\t=>\t${local.replacement.module}\t(devel)\n`;
        for (const changed of [raw.replace(line, ''), raw.replace(line, line.replace('(devel)', 'v9.9.9')),
          raw.replace(line, line.replace(local.replacement.module, './outside'))])
          assert.throws(() => verifyReleaseCore(path, row, key, run(changed), 'linux', undefined, contract), /BuildInfo|graph/);
      }
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('explicit public release names keep all four original archive layouts and byte pins', () => {
  const { contract, index } = fixture();
  validateReleaseContract(contract);
  for (const row of Object.values(contract.platforms)) {
    assert.equal(row.releaseAsset.name, row.archive.releaseName);
    assert.equal(row.releaseAsset.sha256, row.archive.sha256);
    assert.equal(row.releaseAsset.bytes, row.archive.bytes);
    assert.equal(row.releaseAsset.name.includes('1.15.0-polaris-'), false);
    assert.equal(row.version, '1.15.0-polaris-alpha.12');
    assert.equal(contract.tag, 'v1.15.0-polaris-alpha.12');
    const original = index.platforms.find(r => r.id === row.id);
    assert.deepEqual(JSON.parse(upstreamMetadata(contract, row)['provenance.json']).receipt, original);
    assert.ok(contractPublicAssets(contract).includes(row.releaseAsset));
  }
});
test('public release names reject explicit invalid values instead of falling back', () => {
  const name = fixture().contract.platforms.linux.archive.releaseName;
  const invalid = [null, undefined, '', 1, false, {}, [], '../' + name, '/' + name,
    'https://example.invalid/' + name, name.replace('linux-amd64', 'windows-amd64'),
    name.replace('1.15.0', '1.16.0'), name.replace('1.15.0-', '1.15.0-polaris-'), name.replace('sing-box-polaris-', 'sing-box-'),
    name.replace('sing-box-polaris-', 'sing-box-polaris-polaris-'), name + '?download=1',
    name.replaceAll('-', '\\'), name.toUpperCase(), name + '\n'];
  for (const value of invalid) {
    const { contract } = fixture();
    contract.platforms.linux.archive.releaseName = value;
    assert.throws(() => validateReleaseContract(contract), /release archive name/);
  }
  const { contract } = fixture();
  contract.platforms.linux.archive.publicName = name;
  assert.throws(() => validateReleaseContract(contract), /public-name alias/);
});
test('branded public names cannot relax asset identity, bytes or original layout', () => {
  const changes = [
    c => { c.platforms.linux.releaseAsset.name = c.platforms.linux.archive.name; },
    c => { c.platforms.linux.releaseAsset.url = c.platforms.linux.releaseAsset.url.replace('sing-box-polaris-1.', 'sing-box-1.'); },
    c => { c.platforms.linux.releaseAsset.sha256 = 'b'.repeat(64); },
    c => { c.platforms.linux.releaseAsset.bytes++; },
    c => { c.platforms.linux.releaseAsset.releaseId++; },
    c => { c.platforms.linux.releaseAsset.assetId = c.platforms.win.releaseAsset.assetId; },
    c => { c.platforms.linux.archive.name = c.platforms.linux.archive.releaseName; },
    c => { c.platforms.linux.archive.root = c.platforms.linux.archive.root.replace('sing-box-', 'sing-box-polaris-'); },
    c => { c.platforms.linux.id = c.platforms.linux.id.replace('sing-box-', 'sing-box-polaris-'); },
  ];
  for (const change of changes) {
    const { contract } = fixture(); change(contract);
    assert.throws(() => validateReleaseContract(contract));
  }
});

test('native upstream payload uses its validated top-level Go version without legacy-field fallback', () => {
  const { contract } = fixture(), row = contract.platforms.linux;
  validateReleaseContract(contract);
  assert.equal(Object.hasOwn(row, 'sourceFingerprint'), false);
  assert.equal(nativeReleaseGoVersion(contract, row), row.goVersion);
  const missing = structuredClone(row); delete missing.goVersion;
  missing.sourceFingerprint = { goVersion: row.goVersion };
  assert.throws(() => nativeReleaseGoVersion(contract, missing), /Go version/);
  assert.throws(() => nativeReleaseGoVersion(contract, { ...row, goVersion: 'go1.25.5' }), /Go version/);
  assert.throws(() => nativeReleaseGoVersion(contract, { ...row, schema: 'polaris-production-native-receipt-v1' }), /schema/);
});

// Integration uses inert binary headers and real archive extraction/hash checks.
// Go inspection is mocked. No native execution occurs.
test('published consume and packaged verification work with every Actions URL denied', async t => {
  const { contract } = fixture('1.15.0-polaris-beta.1.dev.2'), root = mkdtempSync(join(tmpdir(), 'published-no-actions-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const transport = new Map(), calls = [];
  const encode = value => Buffer.from(JSON.stringify(value));
  const put = (path, bytes) => { mkdirSync(dirname(path), { recursive: true }); writeFileSync(path, bytes); };
  const payloads = new Map();
  for (const [key, row] of Object.entries(contract.platforms)) {
    const target = RELEASE_TARGETS[key], core = Buffer.alloc(256);
    if (key === 'mac-arm64') row.signatureObservation = { state: 'signed', cdHash: '4'.repeat(40), trustValidated: false };
    if (key === 'linux') { core.set([127,69,76,70,2,1]); core.writeUInt16LE(62,18); }
    else if (key === 'win') { core.write('MZ'); core.writeUInt32LE(128,60); core.write('PE\0\0',128); core.writeUInt16LE(0x8664,132); }
    else { core.writeUInt32LE(0xfeedfacf); core.writeUInt32LE(key === 'mac-x64' ? 0x1000007 : 0x100000c,4); }
    core.write(key,200);
    const files = { [target.core]: core, LICENSE: Buffer.from('LICENSE') };
    if (target.sidecar) files[target.sidecar] = cronetFixture(key);
    for (const value of [row.core, ...(row.sidecar ? [row.sidecar] : [])])
      Object.assign(value, { bytes: files[value.member].length, sha256: digest(files[value.member]) });
    Object.assign(row.finalPackageCronetSmoke, { coreSha256: row.core.sha256, librarySha256: row.sidecar?.sha256 ?? null });
    row.buildGraph.settings = { GOOS: target.os, GOARCH: target.arch, CGO_ENABLED: target.cgo, '-trimpath': 'true', '-tags': row.tags };
    row.rawBuildInfo = `fixture: ${row.goVersion}\n\tpath\tgithub.com/sagernet/sing-box/cmd/sing-box\n\tmod\tgithub.com/sagernet/sing-box\t(devel)\n`
      + row.buildGraph.normalModules.map(m => `\tdep\t${m.module}\t${m.version}\t${m.h1}\n`).join('')
      + row.buildGraph.localReplacements.map(m => `\tdep\t${m.module}\t${m.version}\t${m.h1}\n\t=>\t${m.replacement.module}\t${m.replacement.version}\t${m.replacement.h1}\n`).join('')
      + Object.entries(row.buildGraph.settings).map(([k,v]) => `\tbuild\t${k}=${v}\n`).join('');
    const archive = join(root, row.archive.name);
    const entries = Object.entries(files).map(([name, data]) => ({ name: `${row.archive.root}/${name}`, data }));
    writeFileSync(archive, archive.endsWith('.zip')
      ? fixtureZip(entries.map((entry) => ({ ...entry, mode: 0o100755 })))
      : fixtureTar(entries.map((entry) => ({ ...entry, mode: 0o755 }))));
    const bytes = readFileSync(archive);
    Object.assign(row.archive, { bytes: bytes.length, sha256: digest(bytes), members: Object.fromEntries(Object.entries(files).map(([name,b]) => [`${row.archive.root}/${name}`,digest(b)])) });
    Object.assign(row.releaseAsset, { bytes: bytes.length, sha256: digest(bytes) });
    transport.set(row.releaseAsset.url, bytes); payloads.set(row.core.sha256,row);
  }
  const raw = encode(contract), manifest = { desktopRelease: { schema: 'polaris-app-release-selection-v1', contractPath:'scripts/desktop-core/release-contract.json', contractSha256:digest(raw) } };
  put(join(root,manifest.desktopRelease.contractPath),raw);
  const api = `https://api.github.com/repos/${contract.repository}`;
  transport.set(api,encode({id:contract.repositoryId,full_name:contract.repository,private:false}));
  transport.set(api+`/releases/${contract.releaseId}`,encode({id:contract.releaseId,tag_name:contract.tag,draft:false,immutable:false,
    html_url:`https://github.com/${contract.repository}/releases/tag/${contract.tag}`,
    assets:contractPublicAssets(contract).map(a=>({id:a.assetId,name:a.name,size:a.bytes,state:'uploaded',browser_download_url:a.url,digest:`sha256:${a.sha256}`}))}));
  transport.set(api+`/git/ref/tags/${contract.tag}`,encode({ref:`refs/tags/${contract.tag}`,object:{type:'tag',sha:contract.tagObject}}));
  transport.set(api+`/git/tags/${contract.tagObject}`,encode({sha:contract.tagObject,tag:contract.tag,object:{type:'commit',sha:contract.sourceCommit}}));
  transport.set(api+`/git/commits/${contract.sourceCommit}`,encode({sha:contract.sourceCommit,tree:{sha:contract.sourceTree}}));
  const read = async url => { calls.push(url); assert(!url.includes('/actions/'),'Actions forbidden');assert(transport.has(url),url);return transport.get(url); };
  const run = (command,args,options) => {
    if(command==='go'){const row=payloads.get(digest(readFileSync(args.at(-1))));assert(row);return args[0]==='version'?row.rawBuildInfo:row.buildID;}
    return execFileSync(command,args,options);
  };
  const receipts=await consumeRelease(root,manifest,undefined,{read,run,host:'linux'});
  for(const [key,row] of Object.entries(contract.platforms)){
    const receipt=verifyPackagedRelease(root,manifest,key,join(root,'resources',key,row.core.member),run,'linux');
    assert.equal(Object.hasOwn(receipt.publicReadback,'producerReadback'),false);
  }
  assert.equal(Object.keys(receipts).length,4);
  assert.equal(calls.filter(url=>url.includes('/actions/')).length,0);
  const publicURL = api+`/releases/${contract.releaseId}`, publicBytes = transport.get(publicURL);
  for (const mutate of [r=>{r.id++;},r=>{r.draft=true;},r=>{r.tag_name+='changed';},
    r=>{r.assets[0].id++;},r=>{r.assets[0].digest='sha256:'+'0'.repeat(64);},
    r=>{r.assets[0].size++;},r=>{r.assets[0].browser_download_url+='?changed';}]) {
    const changed=JSON.parse(publicBytes);mutate(changed);transport.set(publicURL,encode(changed));
    await assert.rejects(consumeRelease(root,manifest,['linux'],{read,run}));
    transport.set(publicURL,publicBytes);
  }
  const assetURL=contract.platforms.linux.releaseAsset.url, original=transport.get(assetURL);
  transport.set(assetURL,Buffer.alloc(original.length));
  await assert.rejects(consumeRelease(root,manifest,['linux'],{read,run}));transport.set(assetURL,original);
  let reads=0;
  await assert.rejects(consumeRelease(root,manifest,['linux'],{run,read:async url=>{
    if(url===publicURL && ++reads===2){const r=JSON.parse(publicBytes);r.assets[0].digest=null;return encode(r);}
    return read(url);
  }}),/identity changed/);
  // Failed acquisitions never replace the already installed, verified payload.
  verifyPackagedRelease(root,manifest,'linux',join(root,'resources/linux/sing-box'),run,'linux');
  // Reuse this exact original archive fixture. Only Go inspection remains
  // mocked; the cache does not certify it.
  const cacheParent=mkdtempSync(join(tmpdir(),'published-blob-cache-')), blobCacheDir=join(fs.realpathSync(cacheParent),'store');
  t.after(()=>rmSync(cacheParent,{recursive:true,force:true}));
  const reports=[], options={read,run,host:'linux',blobCacheDir,report:line=>reports.push(line)};
  const admissionStop=Error('private upstream cache admission observation only');
  await assert.rejects(consumeRelease(root,manifest,['linux'],{...options,read:async()=>{throw admissionStop;}}),error=>error===admissionStop);
  const cacheSupported=reports.includes('Release blob cache ready');
  assert.equal(reports.includes('Release blob cache unavailable'),!cacheSupported);reports.length=0;

  const payloadURLs=Object.values(contract.platforms).map(row=>row.releaseAsset.url);
  const payloadCount=()=>calls.filter(url=>payloadURLs.includes(url)).length;
  const bytesAt=()=>Object.fromEntries(Object.entries(contract.platforms).map(([key,row])=>[key,digest(readFileSync(join(root,'resources',key,row.core.member)))]));
  await t.test('raw cache upstream cold/warm still reproves both public snapshots',async()=>{
    const n=payloadCount();
    const cold=await consumeRelease(root,manifest,undefined,options), coldBytes=bytesAt();
    assert.equal(payloadCount()-n,4);
    const at=calls.length, first=payloadCount();
    const warm=await consumeRelease(root,manifest,undefined,options);
    assert.deepEqual(warm,cold);assert.deepEqual(bytesAt(),coldBytes);
    assert.equal(payloadCount()-first,cacheSupported?0:4);
    assert.equal(calls.slice(at).filter(url=>url===publicURL).length,2);
    assert.equal(reports.filter(line=>line.endsWith(' hit')).length,cacheSupported?4:0);
    for(const key of Object.keys(contract.platforms))verifyPackagedRelease(root,manifest,key,join(root,'resources',key,contract.platforms[key].core.member),run,'linux');
  });
  await t.test('development consumes the pinned Actions archive without any Release readback', async () => {
    const development = structuredClone(contract), actions = new Map();
    const { repository, repositoryId, sourceCommit } = development;
    development.sourceKind = 'development';
    for (const key of ['releaseId', 'tagObject', 'assetIndex']) delete development[key];
    development.producer = { repository, repositoryId, workflow: '.github/workflows/build.yml', workflowCommit: sourceCommit };
    for (const [key, row] of Object.entries(development.platforms)) {
      const id = 60 + actions.size;
      const zip = fixtureZip([{ name: row.archive.name, data: transport.get(row.releaseAsset.url), method: 8 }]);
      delete row.releaseAsset;
      delete row.archive.releaseName;
      row.finalPackageCronetSmoke = null;
      row.actionsArtifact = { id, name: developmentArtifactName(RELEASE_TARGETS[key]), runId: 10, runAttempt: 2,
        bytes: zip.length, sha256: digest(zip) };
      actions.set(`actions/artifacts/${id}/zip`, zip);
    }
    development.assetIndex = developmentIndex(development.platforms);
    const mutate = [c => { c.releaseId = 100; }, c => { delete c.assetIndex; }, c => { c.platforms.linux.releaseAsset = contract.platforms.linux.releaseAsset; },
      c => { c.platforms.linux.finalPackageCronetSmoke = contract.platforms.linux.finalPackageCronetSmoke; },
      c => { c.platforms.linux.actionsArtifact.id = c.platforms.win.actionsArtifact.id; }];
    for (const change of mutate) {
      const invalid = structuredClone(development); change(invalid);
      assert.throws(() => validateReleaseContract(invalid));
    }
    const developmentRaw = encode(development);
    const selection = { desktopRelease: { ...manifest.desktopRelease, contractSha256: digest(developmentRaw) } };
    put(join(root, selection.desktopRelease.contractPath), developmentRaw);
    const actionsReads = [], readback = join(root, 'resources/.release-receipts/public-readback.json');
    const proof = { run, host: 'linux', read: () => assert.fail('Release forbidden'), actionsRequest: async path => {
      assert(actions.has(path)); actionsReads.push(path); return actions.get(path);
    } };
    const receipts = await consumeRelease(root, selection, undefined, proof);
    assert.deepEqual(actionsReads, [...actions.keys()]);
    assert(!fs.existsSync(readback));
    if (cacheSupported) {
      const cached = await consumeRelease(root, selection, undefined, { ...proof, blobCacheDir,
        actionsRequest: () => assert.fail('Exact cached archive should be reused') });
      assert.deepEqual(cached, receipts);
    }
    for (const [key, row] of Object.entries(development.platforms)) {
      const core = join(root, 'resources', key, row.core.member);
      const receipt = verifyPackagedRelease(root, selection, key, core, run, 'linux');
      assert.deepEqual(receipt, receipts[key]);
      assert.equal(receipt.sourceKind, 'development');
      assert.equal(Object.hasOwn(receipt, 'publicReadback'), false);
      assert.deepEqual(receipt.actionsArtifact, row.actionsArtifact);
      const provenance = JSON.parse(upstreamMetadata(development, row)['provenance.json']);
      assert.deepEqual(provenance.actionsArtifact, row.actionsArtifact);
      assert.equal(provenance.receipt.finalPackageCronetSmoke, null);
    }
    await assert.rejects(consumeRelease(root, selection, ['win'], { ...proof,
      actionsRequest: async path => Buffer.alloc(actions.get(path).length) }), /Actions ZIP bytes differ/);
    verifyPackagedRelease(root, selection, 'win', join(root, 'resources/win/sing-box.exe'), run, 'linux');
    put(join(root, manifest.desktopRelease.contractPath), raw);
    await consumeRelease(root, manifest, undefined, { run, read, host: 'linux' });
    assert(fs.existsSync(readback));
    for (const [key, row] of Object.entries(contract.platforms))
      verifyPackagedRelease(root, manifest, key, join(root, 'resources', key, row.core.member), run, 'linux');
  });
});


const versionCases = JSON.parse(readFileSync(new URL('../lib/polaris-version-fixtures.json', import.meta.url), 'utf8'));
test('shared version corpus retains patch tags and exact original/public archive mapping', () => {
  for (const version of versionCases.accepted) {
    const { contract, index } = fixture(version);
    assert.equal(validateReleaseContract(contract), contract, version);
    for (const row of Object.values(contract.platforms)) {
      assert.equal(row.version, version);
      assert.equal(row.tag, `v${version}`);
      assert.ok(row.archive.root.startsWith(`sing-box-${version}-`));
      assert.ok(row.releaseAsset.name.startsWith(`sing-box-polaris-${version.replace('-polaris-', '-')}-`));
      assert.ok(row.releaseAsset.url.includes(`/v${version}/`));
      assert.deepEqual(JSON.parse(upstreamMetadata(contract, row)['provenance.json']).receipt,
        index.platforms.find(original => original.id === row.id));
    }
  }
  for (const version of versionCases.rejected) {
    assert.throws(() => validateReleaseContract(fixture(version).contract), undefined, JSON.stringify(version));
  }
});
test('patch syntax never substitutes for complete release identity or matching raw versions', () => {
  const version = '1.15.0-polaris-alpha.12.1';
  for (const mutate of [
    c => { c.tag = 'v1.15.0-polaris-alpha.12'; },
    c => { c.repository = 'SagerNet/sing-box'; },
    c => { c.repositoryId = 1407705262; },
    c => { c.platforms.linux.version = '1.15.0-polaris-alpha.12'; },
    c => { c.platforms.linux.sourceCommit = 'f'.repeat(40); },
    c => { c.platforms.linux.sourceTree = 'f'.repeat(40); },
    c => { c.platforms.linux.releaseAsset.releaseId++; },
    c => { c.platforms.linux.releaseAsset.sha256 = 'f'.repeat(64); },
    c => { c.platforms.linux.releaseAsset.url = c.platforms.linux.releaseAsset.url.replace('.12.1/', '.12/'); },
    c => { c.platforms.linux.archive.releaseName = c.platforms.linux.archive.releaseName.replace('.12.1-', '.12-'); },
  ]) {
    const { contract } = fixture(version); mutate(contract);
    assert.throws(() => validateReleaseContract(contract));
  }
});

test('Core import requires the verified public index for the formal tag', async () => {
  const tag = 'v1.15.0-polaris-alpha.16.5', name = 'polaris-upstream-native-assets.json';
  const raw = Buffer.from('{"schema":"polaris-upstream-native-assets-v1"}');
  const url = `https://github.com/polaris-arch/sing-box-polaris/releases/download/${tag}/${name}`;
  const asset = { name, state: 'uploaded', size: raw.length, digest: `sha256:${digest(raw)}`, browser_download_url: url };
  const release = { draft: false, tag_name: tag, body: 'Audit: https://github.com/polaris-arch/sing-box-polaris/actions/runs/42', assets: [asset] };
  const read = async (...args) => {
    assert.deepEqual(args, [url, raw.length, true]);
    return raw;
  };
  assert.deepEqual(await readReleaseIndex(release, tag, read), raw);
  for (const assets of [[], [asset, asset]]) {
    await assert.rejects(readReleaseIndex({ ...release, assets }, tag, read), /one Release native asset index/);
  }
  await assert.rejects(readReleaseIndex(release, tag, async () => Buffer.alloc(raw.length)), /bytes differ/);
  await assert.rejects(readReleaseIndex({ ...release, draft: true }, tag, read), /published Core release/);
  const dev = tag + '.dev.1';
  await assert.rejects(readReleaseIndex({ ...release, tag_name: dev }, dev, read), /published Core release/);
});
