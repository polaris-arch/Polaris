#!/usr/bin/env node
// Dependency policy gate. Default mode runs on every CI change:
//  1. every shipped target compiles one version line per crate, except the pairs in ALLOWED that an
//     upstream crate still forces; cargo may move an open range to another copy on any `cargo update`;
//  2. every [patch.crates-io] entry is used (Cargo.lock has no [[patch.unused]]);
//  3. every vendor/<crate> copy equals its crates.io release (checksum from the crates.io index) apart
//     from Cargo.toml, the packaging files vendor/README.md says were dropped, and files named in that
//     crate's README row.
// --watch [--audit-lock <file>] runs weekly: lists vendored crates with a newer release in the same version line, and
// writes a Cargo.lock copy in which vendored crates carry their registry source, because `cargo audit`
// skips path packages.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join, relative } from 'node:path';

const ROOT = new URL('..', import.meta.url).pathname;
const HEADERS = { 'user-agent': 'dependency-policy-check/1.0' };
const REGISTRY = 'registry+https://github.com/rust-lang/crates.io-index';
const TARGETS = ['x86_64-unknown-linux-gnu', 'x86_64-pc-windows-msvc', 'aarch64-apple-darwin', 'x86_64-apple-darwin',
  'aarch64-linux-android', 'armv7-linux-androideabi', 'aarch64-apple-ios'];
// crate -> version lines allowed side by side, and the upstream crate that still pins the older one.
const ALLOWED = new Map(Object.entries({
  getrandom: ['0.2', '0.3', '0.4'], // ring 0.17, tauri 2
  hashbrown: ['0.12', '0.17'], indexmap: ['1', '2'], // schemars 0.8 via tauri-utils
  jni: ['0.21', '0.22'], 'jni-sys': ['0.3', '0.4'], thiserror: ['1', '2'], 'thiserror-impl': ['1', '2'], // tauri 2, ndk 0.9
  syn: ['2', '3'],
  'windows-link': ['0.2', '0.101'], // windows 0.62 via tauri, tao, wry, webview2-com
}));
const DROPPED = (path) => ['.cargo_vcs_info.json', 'Cargo.toml.orig', 'Cargo.lock'].includes(path) || path.startsWith('.github/');

const versionLine = (version) => {
  const [major, minor] = version.split('.');
  return major === '0' ? `0.${minor}` : major;
};
const newer = (a, b) => {
  const [x, y] = [a, b].map((v) => v.split(/[.+-]/).slice(0, 3).map(Number));
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] > y[i];
  return false;
};
const sha256 = (data) => createHash('sha256').update(data).digest('hex');
// .gitattributes stores every text file with LF, so compare vendored copies with CRLF folded to LF.
const textDigest = (data) => sha256(Buffer.from(data.toString('latin1').replace(/\r\n/g, '\n'), 'latin1'));
const walk = (dir, base = dir) => readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
  const path = join(dir, entry.name);
  return entry.isDirectory() ? walk(path, base) : [relative(base, path)];
});
async function get(url) {
  const response = await fetch(url, { headers: HEADERS });
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
  return Buffer.from(await response.arrayBuffer());
}

function vendoredCrates() {
  const manifest = readFileSync(join(ROOT, 'Cargo.toml'), 'utf8');
  const section = manifest.split(/^\[patch\.crates-io\]$/m)[1]?.split(/^\[/m)[0] ?? '';
  return [...section.matchAll(/^([\w-]+)\s*=\s*\{\s*path\s*=\s*"(vendor\/[\w.-]+)"\s*\}/gm)].map(([, name, path]) => {
    const pkg = readFileSync(join(ROOT, path, 'Cargo.toml'), 'utf8').split(/^\[package\]$/m)[1].split(/^\[/m)[0];
    const field = (key) => pkg.match(new RegExp(`^${key} = "([^"]+)"`, 'm'))?.[1];
    if (field('name') !== name) throw new Error(`${path}: package name ${field('name')} != patch key ${name}`);
    return { name, version: field('version'), path };
  });
}

function checkDuplicates(failures) {
  const seen = new Set();
  for (const target of TARGETS) {
    const tree = execFileSync('cargo', ['tree', '--locked', '--workspace', '--target', target, '-e', 'normal,build',
      '--prefix', 'none', '--format', '{p}'], { cwd: ROOT, encoding: 'utf8', maxBuffer: 64 * 1024 ** 2 });
    const lines = new Map();
    for (const row of tree.split('\n')) {
      const [name, version] = row.split(' ');
      if (!version?.startsWith('v')) continue;
      if (!lines.has(name)) lines.set(name, new Set());
      lines.get(name).add(versionLine(version.slice(1)));
    }
    for (const [name, found] of lines) {
      if (found.size < 2) continue;
      seen.add(name);
      const allowed = ALLOWED.get(name) ?? [];
      if ([...found].some((line) => !allowed.includes(line))) failures.push(`${target}: ${name} compiled as ${[...found].sort().join(', ')}`);
    }
  }
  const stale = [...ALLOWED.keys()].filter((name) => !seen.has(name));
  if (stale.length) console.log(`No longer duplicated, remove from ALLOWED: ${stale.join(', ')}`);
}

function checkUnusedPatches(failures) {
  const lock = readFileSync(join(ROOT, 'Cargo.lock'), 'utf8');
  const unused = lock.split(/^\[\[patch\.unused\]\]$/m).slice(1).map((block) => block.match(/^name = "([^"]+)"/m)?.[1]);
  for (const name of unused) failures.push(`Cargo.lock: [patch.crates-io] entry ${name} is not used; re-vendor the current release or drop the patch`);
}

function readmeRows() {
  const rows = new Map();
  for (const line of readFileSync(join(ROOT, 'vendor/README.md'), 'utf8').split('\n')) {
    const cells = line.split('|').map((cell) => cell.trim());
    if (cells.length < 3 || !/@\d/.test(cells[1])) continue;
    const files = [...line.matchAll(/`([\w./-]+\.[a-z]+)`/g)].map((match) => match[1]).filter((file) => file.includes('/') || file.endsWith('.rs'));
    for (const id of cells[1].split(/[、,，\s]+/).filter(Boolean)) rows.set(id, new Set(files));
  }
  return rows;
}

async function indexEntries(name) {
  const lower = name.toLowerCase();
  const path = lower.length <= 2 ? `${lower.length}/${lower}` : lower.length === 3 ? `3/${lower[0]}/${lower}`
    : `${lower.slice(0, 2)}/${lower.slice(2, 4)}/${lower}`;
  return (await get(`https://index.crates.io/${path}`)).toString('utf8').trim().split('\n').map((row) => JSON.parse(row));
}

async function crateIndexChecksum(name, version) {
  const entry = (await indexEntries(name)).find((row) => row.vers === version);
  if (!entry) throw new Error(`${name} ${version} is not in the crates.io index`);
  return entry.cksum;
}

async function upstreamCrate(name, version) {
  const checksum = await crateIndexChecksum(name, version);
  const cacheRoot = join(process.env.CARGO_HOME ?? join(homedir(), '.cargo'), 'registry/cache');
  const cached = existsSync(cacheRoot) ? readdirSync(cacheRoot).map((dir) => join(cacheRoot, dir, `${name}-${version}.crate`)).find(existsSync) : undefined;
  const archive = cached ? readFileSync(cached) : await get(`https://static.crates.io/crates/${name}/${name}-${version}.crate`);
  if (sha256(archive) !== checksum) throw new Error(`${name} ${version}: .crate checksum differs from the crates.io index`);
  return archive;
}

async function checkVendored(crates, failures) {
  const rows = readmeRows();
  const work = mkdtempSync(join(tmpdir(), 'polaris-vendor-'));
  try {
    for (const { name, version, path } of crates) {
      const declared = rows.get(`${name}@${version}`);
      if (!declared) { failures.push(`${path}: no vendor/README.md row for ${name}@${version}`); continue; }
      const archive = join(work, `${name}.crate`);
      writeFileSync(archive, await upstreamCrate(name, version));
      execFileSync('tar', ['-xzf', archive, '-C', work]);
      const upstreamDir = join(work, `${name}-${version}`), localDir = join(ROOT, path);
      const upstream = new Map(walk(upstreamDir).map((file) => [file, textDigest(readFileSync(join(upstreamDir, file)))]));
      // Tracked files only: Android builds leave ignored output (android/.tauri) inside plugin copies.
      const tracked = execFileSync('git', ['ls-files', '-z', '--', path], { cwd: ROOT, encoding: 'utf8' }).split('\0').filter(Boolean);
      const local = new Map(tracked.map((file) => [relative(path, file), textDigest(readFileSync(join(ROOT, file)))]));
      const changed = new Set();
      for (const [file, digest] of local) if (upstream.get(file) !== digest) changed.add(file);
      for (const file of upstream.keys()) if (!local.has(file) && !DROPPED(file)) failures.push(`${path}: ${file} removed without being a dropped packaging file`);
      for (const file of changed) if (file !== 'Cargo.toml' && !declared.has(file)) failures.push(`${path}: ${file} differs from ${name} ${version} but is not named in vendor/README.md`);
      for (const file of declared) if (!changed.has(file)) failures.push(`${path}: vendor/README.md names ${file}, which is identical to ${name} ${version}`);
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
  const vendored = new Set(crates.map(({ name, version }) => `${name}@${version}`));
  for (const id of rows.keys()) if (!vendored.has(id)) failures.push(`vendor/README.md lists ${id}, which is not patched in Cargo.toml`);
}

async function watch(crates, auditLock) {
  const moved = [];
  for (const { name, version } of crates) {
    // Only releases our dependents can take (same version line) shadow fixes behind the patch.
    const latest = (await indexEntries(name)).filter((row) => !row.yanked && !row.vers.includes('-') && versionLine(row.vers) === versionLine(version))
      .map((row) => row.vers).reduce((best, vers) => (newer(vers, best) ? vers : best), version);
    if (latest !== version) moved.push(`${name}: vendored ${version}, crates.io ${latest}; re-vendor ${latest}, or drop the patch if it already accepts our versions`);
  }
  if (auditLock) {
    const names = new Set(crates.map(({ name }) => name));
    const lock = readFileSync(join(ROOT, 'Cargo.lock'), 'utf8').replace(/^name = "([^"]+)"\nversion = "([^"]+)"\n(?!source)/gm,
      (block, name) => (names.has(name) ? `${block}source = "${REGISTRY}"\n` : block));
    writeFileSync(auditLock, lock);
  }
  return moved;
}

const args = process.argv.slice(2);
const crates = vendoredCrates();
if (args[0] === '--watch') {
  const index = args.indexOf('--audit-lock');
  const moved = await watch(crates, index > 0 ? args[index + 1] : undefined);
  if (moved.length) {
    console.error(`Vendored crates behind crates.io:\n${moved.join('\n')}`);
    process.exit(1);
  }
  console.log(`All ${crates.length} vendored crates are on the newest release of their version line.`);
} else {
  const failures = [];
  checkDuplicates(failures);
  checkUnusedPatches(failures);
  await checkVendored(crates, failures);
  if (failures.length) {
    console.error(`Dependency policy violations:\n${failures.join('\n')}`);
    process.exit(1);
  }
  console.log(`One version line per crate on ${TARGETS.length} targets (apart from ${ALLOWED.size} upstream-pinned crates); ${crates.length} vendored crates match crates.io apart from declared changes.`);
}
