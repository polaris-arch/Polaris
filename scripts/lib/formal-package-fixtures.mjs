// Shared inert fixtures. Linux/ZIP containers are real; 7-Zip-only formats use
// an explicit controlled backend, never native package/signature evidence.
import { chmodSync, cpSync, mkdirSync, copyFileSync, writeFileSync, mkdtempSync, rmSync, symlinkSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { tmpdir } from 'node:os';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { crc32, deflateRawSync, gzipSync } from 'node:zlib';

import { RELEASE_TARGETS } from '../desktop-core/release-consumer.mjs';
import { digest } from '../desktop-core/source-graph.mjs';

// Frozen G4 source coordinates, with synthetic payloads only. These tests do
// not assert that a release exists or that any native artifact has passed.
const hash = 'a'.repeat(64), commit = '55300c55560bcc604fd9675c5526b5713db81cc1',
  tree = '7767ba9a9901a061ff07db7716baed7896cfefbc';

export function formalReleaseFixture(version = '1.15.0-polaris-alpha.12') {
  let id = 1;
  const contract = { schema: 'polaris-upstream-native-release-consumer-v1', providerContract: 'polaris-upstream-native-release-v1',
    repository: 'polaris-arch/sing-box-polaris', repositoryId: 1421657509, releaseId: 100,
    version, tag: `v${version}`, tagObject: 'd'.repeat(40), sourceCommit: commit, sourceTree: tree, sourcePolicy: { goVersion: '1.26.8' },
    producer: { repository: 'polaris-arch/sing-box-polaris', repositoryId: 1421657509, workflow: '.github/workflows/build.yml', workflowCommit: commit, runId: 1, runAttempt: 1, nativeJobs: Object.fromEntries(Object.entries({ linux: 'linux-amd64-purego', win: 'windows-amd64', 'mac-x64': 'darwin-amd64', 'mac-arm64': 'darwin-arm64' }).map(([key, id], i) => [key, { id: i + 1, name: `Native final-package Cronet and gVisor smoke (${id})` }])) },
    legalFiles: ['LICENSE', 'NOTICE', 'go-1.26.8/LICENSE'].map((name) => ({ path: `licenses/${name}`, content: name, bytes: Buffer.byteLength(name), sha256: digest(name) })), platforms: {} };
  const asset = (name) => ({ name, bytes: 1, sha256: hash, assetId: id++, releaseId: 100,
    url: `https://github.com/${contract.repository}/releases/download/${contract.tag}/${name}` });
  contract.sourceArchive = { name: `sing-box-polaris-${commit}.tar.gz`, bytes: 1, sha256: hash,
    url: `https://github.com/${contract.repository}/archive/${commit}.tar.gz` };
  for (const [key, target] of Object.entries(RELEASE_TARGETS)) {
    const root = `sing-box-${contract.version}-${target.os}-${target.arch}`;
    const payload = (member) => ({ member, bytes: 1, sha256: hash });
    const linkage = target.sidecar ? 'shared-purego' : 'static-cgo';
    const row = { schema: 'polaris-upstream-native-receipt-v1', id: root, target: `${target.os}/${target.arch}`,
      variant: { linkage, libc: '', goarm: '', gomips: '', go386: '', legacy: false },
      version: contract.version, tag: contract.tag, sourceCommit: commit, sourceTree: tree, goVersion: 'go1.26.8', buildID: '', rawBuildInfo: 'fixture: go1.26.8\n',
      tags: ['with_gvisor', 'with_naive_outbound', ...(target.sidecar ? ['with_purego'] : [])].join(','),
      sourceIdentity: { sourceOverlay: 0, goModSha256: hash, goSumSha256: hash, replacements: [{ module: 'github.com/sagernet/sing-tun', path: './third_party/sing-tun', tree }] },
      buildGraph: { settings: {}, normalModules: [{ module: 'example.invalid/fixture', version: 'v1.0.0', h1: 'h1:YQ=' }], prebuiltAcquisitionModules: [],
        localReplacements: [{ module: 'github.com/sagernet/sing-tun', version: 'v1.0.0', h1: '', replacement: { module: './third_party/sing-tun', version: '(devel)', h1: '' } }] },
      core: payload(target.core), sidecar: target.sidecar ? payload(target.sidecar) : null,
      archive: { name: root + target.suffix, root, bytes: 1, sha256: hash, members: Object.fromEntries([target.core, 'LICENSE', ...(target.sidecar ? [target.sidecar] : [])].map((name) => [`${root}/${name}`, hash])) },
      signatureObservation: key.startsWith('mac-') ? { state: 'unsigned', cdHash: null, trustValidated: false } : null,
      finalPackageCronetSmoke: { status: 'passed', os: target.os, arch: target.arch, go: 'go1.26.8', gvisorCompiled: true, naiveOutbound: true, linkage,
        version: '150.0.0.1', librarySha256: target.sidecar ? hash : null, coreSha256: hash }, releaseAsset: asset(root + target.suffix) };
    contract.platforms[key] = row;
  }
  // Original producer rows, as recorded in each installed provenance.json.
  const index = structuredClone({ platforms: Object.values(contract.platforms).map(({ releaseAsset, ...row }) => row) });
  for (const row of index.platforms) {
    row.archive.releaseName = 'sing-box-polaris-' + row.archive.name.slice('sing-box-'.length);
  }
  for (const row of Object.values(contract.platforms)) {
    row.archive.releaseName = 'sing-box-polaris-' + row.archive.name.slice('sing-box-'.length).replace('-polaris-', '-');
    row.releaseAsset.name = row.archive.releaseName;
    row.releaseAsset.url = `https://github.com/${contract.repository}/releases/download/${contract.tag}/${row.releaseAsset.name}`;
  }
  return { contract, index };
}

export function fixtureZip(entries) {
  const localEntries = [], centralEntries = [];
  let offset = 0;
  for (const { name, data, mode = 0o100644, method = 0, flags = 0 } of entries) {
    const filename = Buffer.from(name), payload = Buffer.from(data);
    const packed = method === 8 ? deflateRawSync(payload) : payload;
    const crc = crc32(payload);
    const local = Buffer.alloc(30), central = Buffer.alloc(46);
    local.writeUInt32LE(0x04034b50);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(flags, 6);
    local.writeUInt16LE(method, 8);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(packed.length, 18);
    local.writeUInt32LE(payload.length, 22);
    local.writeUInt16LE(filename.length, 26);
    central.writeUInt32LE(0x02014b50);
    central.writeUInt16LE(3 << 8 | 20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(flags, 8);
    central.writeUInt16LE(method, 10);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(packed.length, 20);
    central.writeUInt32LE(payload.length, 24);
    central.writeUInt16LE(filename.length, 28);
    central.writeUInt32LE((mode << 16) >>> 0, 38);
    central.writeUInt32LE(offset, 42);
    localEntries.push(local, filename, packed);
    centralEntries.push(central, filename);
    offset += local.length + filename.length + packed.length;
  }
  const central = Buffer.concat(centralEntries), eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(central.length, 12);
  eocd.writeUInt32LE(offset, 16);
  return Buffer.concat([...localEntries, central, eocd]);
}
export function fixtureTar(entries) {
  const { Header, Pax } = createRequire(new URL('../../ui/package.json', import.meta.url))('tar');
  const blocks = [];
  for (const { name, data = '', mode = 0o644, type = 'File', linkpath = '', pax, globalPax } of entries) {
    const payload = Buffer.from(data);
    const header = new Header({ path: name, size: payload.length, mode, type, linkpath });
    if (globalPax) blocks.push(new Pax(globalPax, true).encode());
    if (header.encode() || pax) blocks.push(new Pax({ path: name, size: payload.length, mode, linkpath, ...pax }).encode());
    blocks.push(header.block, payload, Buffer.alloc((512 - payload.length % 512) % 512));
  }
  return gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]));
}
// Hand-built ustar entry for header shapes node-tar's encoder never writes.
export function rawTarEntry({ name, prefix = '', type = '0', mode = 0o644, linkpath = '' }, data = '') {
  const body = Buffer.from(data), block = Buffer.alloc(512);
  const put = (text, at, length) => Buffer.from(text).copy(block, at, 0, length);
  const octal = (value, length) => value.toString(8).padStart(length - 1, '0') + '\0';
  put(name, 0, 100); put(octal(mode, 8), 100, 8); put(octal(0, 8), 108, 8); put(octal(0, 8), 116, 8);
  put(octal(body.length, 12), 124, 12); put(octal(0, 12), 136, 12); put(type, 156, 1); put(linkpath, 157, 100);
  put('ustar\0', 257, 6); put('00', 263, 2); put(prefix, 345, 155);
  block.fill(32, 148, 156);
  put(octal(block.reduce((sum, byte) => sum + byte, 0), 7) + ' ', 148, 8);
  return Buffer.concat([block, body, Buffer.alloc((512 - body.length % 512) % 512)]);
}
export function paxRecords(fields) {
  return Object.entries(fields).map(([key, value]) => {
    const size = Buffer.byteLength(` ${key}=${value}\n`);
    let length = size + 1;
    while (String(length).length + size !== length) length = String(length).length + size;
    return `${length} ${key}=${value}\n`;
  }).join('');
}
export function copyPackagingSource(original, root) {
  mkdirSync(join(root, 'scripts'), { recursive: true });
  for (const dir of ['desktop-core', 'lib']) cpSync(join(original, 'scripts', dir), join(root, 'scripts', dir), { recursive: true, filter: p => !p.includes('__pycache__') && !p.includes('node_modules') });
  for (const name of ['verify-packaging.mjs', 'postprocess-appimage.mjs', 'release-assets.mjs', 'retired-brand-source.mjs']) {
    copyFileSync(join(original, 'scripts', name), join(root, 'scripts', name));
  }
  mkdirSync(join(root, 'packaging'), { recursive: true });
  copyFileSync(join(original, 'packaging/desktop-product-identifier.txt'), join(root, 'packaging/desktop-product-identifier.txt'));
  mkdirSync(join(root, 'assets/branding'), { recursive: true });
  copyFileSync(join(original, 'assets/branding/polaris-logo.svg'), join(root, 'assets/branding/polaris-logo.svg'));
  if (process.platform === 'linux') {
    const require = createRequire(join(original, 'ui/package.json'));
    const modules = join(root, 'ui/node_modules');
    mkdirSync(modules, { recursive: true });
    symlinkSync(dirname(require.resolve('tar/package.json')), join(modules, 'tar'), 'dir');
  }
  mkdirSync(join(root,'src-tauri'),{recursive:true});
  copyFileSync(join(original, 'Cargo.toml'), join(root, 'Cargo.toml'));
  for (const name of ['Cargo.toml','core-manifest.json','build.rs','tauri.conf.json','tauri.linux.conf.json','tauri.windows.conf.json','tauri.macos-x64.conf.json','tauri.macos-arm64.conf.json']) copyFileSync(join(original,'src-tauri',name),join(root,'src-tauri',name));
}
export function writeLinuxFixture(stage, path) {
  if (path.endsWith('.deb')) {
    mkdirSync(join(stage, 'DEBIAN'), { recursive: true });
    writeFileSync(join(stage, 'DEBIAN/control'), 'Package: polaris-control\nVersion: 1.0\nArchitecture: amd64\nMaintainer: Polaris <test@example.invalid>\nDescription: inert source regression\n');
    execFileSync('dpkg-deb', ['--build', '--root-owner-group', stage, path], { stdio: 'pipe', timeout: 30_000 });
  } else {
    execFileSync('mksquashfs', [stage, path, '-noappend', '-processors', '1', '-quiet'], { stdio: 'pipe', timeout: 30_000 });
  }
}
export function writeFormalAssets(directory, names) {
  mkdirSync(directory, { recursive: true });
  for (const name of names) {
    const path = join(directory, name);
    if (/\.(dmg|exe)$/.test(name)) {
      const windows = name.endsWith('.exe');
      const files = windows
        ? { 'polaris.exe': 'ordinary App', '_up_/resources/win/polaris-helper.exe': 'ordinary Helper' }
        : { 'Polaris.app/Contents/MacOS/polaris': 'ordinary App', 'Polaris.app/Contents/Resources/_up_/resources/mac-x64/polaris-helper': 'ordinary Helper' };
      writeFileSync(path, JSON.stringify({ kind: windows ? 'Nsis' : 'HFS', files }));
    } else if (/\.(zip|apk)$/.test(name)) {
      const files = name.endsWith('.apk')
        ? { 'lib/arm64-v8a/libpolaris_lib.so': 'ordinary App' }
        : { 'polaris.exe': 'ordinary App', '_up_/resources/win/polaris-helper.exe': 'ordinary Helper' };
      writeFileSync(path, fixtureZip(Object.entries(files).map(([name, data]) => ({ name, data, method: 8 }))));
    } else {
      const stage = mkdtempSync(join(tmpdir(), 'polaris-package-fixture-'));
      try {
        for (const [name, data] of Object.entries({ 'usr/bin/polaris': 'ordinary App', 'usr/lib/Polaris/_up_/resources/linux/polaris-helper': 'ordinary Helper' })) {
          const path = join(stage, name);
          mkdirSync(dirname(path), { recursive: true });
          writeFileSync(path, data);
          if (name === 'usr/bin/polaris') chmodSync(path, 0o755);
        }
        writeLinuxFixture(stage, path);
      } finally {
        rmSync(stage, { recursive: true, force: true });
      }
    }
  }
  if (!names.some(n=>/\.(exe|dmg)$/.test(n))) return {...process.env};
  const tools=join(dirname(directory),'.fixture-tools');mkdirSync(tools,{recursive:true});
  writeFileSync(join(tools, '7zz'), `#!/usr/bin/env node
const { readFileSync } = require('node:fs');
const args = process.argv.slice(2);
if (args[0] === 'i') { console.log('7-Zip 24.09\\nNsis'); process.exit(0); }
const record = JSON.parse(readFileSync(args[0] === 'l' ? args.at(-1) : args.at(-2), 'utf8'));
if (args[0] === 'l') {
  if (record.listing !== undefined) process.stdout.write(record.listing);
  else console.log('Type = ' + record.kind + '\\n----------\\n' + Object.entries(record.files)
    .map(([name, value]) => 'Path = ' + name + '\\nSize = ' + Buffer.byteLength(value)).join('\\n\\n'));
} else {
  const isNsis = record.kind === 'Nsis' || record.listing?.includes('Type = Nsis');
  if (!args.includes('-spd') || (!isNsis && !args.includes('-sns-'))) process.exit(22);
  process.stdout.write(record.files[args.at(-1)]);
}
`, { mode: 0o700 });
  return { ...process.env, PATH: tools + ':' + process.env.PATH };
}
