#!/usr/bin/env node
// Dependency policy gate. Default mode runs on every CI change:
//  1. every shipped target compiles one version line per crate, except the pairs in ALLOWED that an
//     upstream crate still forces; cargo may move an open range to another copy on any `cargo update`;
//  2. every [patch.crates-io] entry is used (Cargo.lock has no [[patch.unused]]);
//  3. every vendor/<crate> copy equals its crates.io release (checksum from the crates.io index) apart
//     from the dropped packaging files and the reviewed changes pinned by content in PINS, so a later edit
//     to an already patched file fails until the pin is renewed with --pin;
// --pin rewrites PINS from the vendored copies as they are; run it after reviewing a vendor change.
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
  // Slint 1.19's compiler uses rowan and smol_str. Its renderer uses clru.
  // Skia's generator and btls-sys also require separate bindgen releases.
  bindgen: ['0.72', '0.73'],
  hashbrown: ['0.14', '0.16', '0.17'],
  libloading: ['0.8', '0.9'], // graphics loaders and clang-sys
  'rustc-hash': ['1', '2'], // rowan and bindgen
  smol_str: ['0.2', '0.3'], // winit and Slint
  syn: ['2', '3'], // Slint / zerocopy macros and the workspace's derive macros

  // winit 0.30 uses an older Wayland client than Slint's smithay-clipboard.
  'smithay-client-toolkit': ['0.19', '0.20'],
  calloop: ['0.13', '0.14'],
  'calloop-wayland-source': ['0.3', '0.4'],
  rustix: ['0.38', '1'],
  'linux-raw-sys': ['0.4', '0.12'],
  thiserror: ['1', '2'],
  'thiserror-impl': ['1', '2'],
  'tiny-skia': ['0.11', '0.12'], // winit window decorations and Slint SVGs
  'tiny-skia-path': ['0.11', '0.12'],
  // AccessKit / AT-SPI and the native session bus and notifications.
  zbus: ['5', '6'],
  zbus_macros: ['5', '6'],
  'quick-xml': ['0.41', '0.42', '0.43'], // Wayland scanner, plist and Windows Wi-Fi

  // winit and AccessKit still require the previous Apple bindings.
  block2: ['0.5', '0.6'],
  objc2: ['0.5', '0.6'],
  'objc2-app-kit': ['0.2', '0.3'],
  'objc2-foundation': ['0.2', '0.3'],
  'core-foundation': ['0.9', '0.10'], // winit and native certificate verification
  bitflags: ['1', '2'], // Core Graphics and the current system bindings

  // Slint, AccessKit, Skia and wgpu use windows 0.62. Polaris uses 0.101.
  // winit/Glutin and the clipboard also pin older windows-sys.
  windows: ['0.62', '0.101'],
  'windows-core': ['0.62', '0.101'],
  'windows-collections': ['0.3', '0.101'],
  'windows-future': ['0.3', '0.101'],
  'windows-implement': ['0.60', '0.101'],
  'windows-interface': ['0.59', '0.101'],
  'windows-link': ['0.2', '0.101'],
  'windows-numerics': ['0.3', '0.101'],
  'windows-result': ['0.4', '0.101'],
  'windows-strings': ['0.5', '0.101'],
  'windows-sys': ['0.52', '0.61', '0.101'],
  'windows-threading': ['0.2', '0.101'],
}));
const PINS = 'vendor/reviewed-changes.sha256';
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

function readmeIds() {
  const ids = new Set();
  for (const line of readFileSync(join(ROOT, 'vendor/README.md'), 'utf8').split('\n')) {
    const cells = line.split('|').map((cell) => cell.trim());
    if (cells.length < 3 || !/@\d/.test(cells[1])) continue;
    for (const id of cells[1].split(/[、,，\s]+/).filter(Boolean)) ids.add(id);
  }
  return ids;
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

// Returns `vendor/<crate>/<file>` -> digest for every file that differs from the crates.io release.
async function vendoredChanges(crates, failures) {
  const ids = readmeIds();
  const changes = new Map();
  const work = mkdtempSync(join(tmpdir(), 'polaris-vendor-'));
  try {
    for (const { name, version, path } of crates) {
      if (!ids.has(`${name}@${version}`)) failures.push(`${path}: no vendor/README.md row for ${name}@${version}`);
      const archive = join(work, `${name}.crate`);
      writeFileSync(archive, await upstreamCrate(name, version));
      execFileSync('tar', ['-xzf', archive, '-C', work]);
      const upstreamDir = join(work, `${name}-${version}`);
      const upstream = new Map(walk(upstreamDir).map((file) => [file, textDigest(readFileSync(join(upstreamDir, file)))]));
      // Compare tracked sources only. Local build output is outside the vendor manifest.
      const tracked = execFileSync('git', ['ls-files', '-z', '--', path], { cwd: ROOT, encoding: 'utf8' }).split('\0').filter(Boolean);
      const local = new Set(tracked.map((file) => relative(path, file)));
      for (const file of local) {
        const digest = textDigest(readFileSync(join(ROOT, path, file)));
        if (upstream.get(file) !== digest) changes.set(`${path}/${file}`, digest);
      }
      for (const file of upstream.keys()) if (!local.has(file) && !DROPPED(file)) failures.push(`${path}: ${file} removed without being a dropped packaging file`);
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
  const vendored = new Set(crates.map(({ name, version }) => `${name}@${version}`));
  for (const id of ids) if (!vendored.has(id)) failures.push(`vendor/README.md lists ${id}, which is not patched in Cargo.toml`);
  return changes;
}

function checkPins(changes, failures) {
  const pins = new Map(readFileSync(join(ROOT, PINS), 'utf8').split('\n').filter((line) => line && !line.startsWith('#'))
    .map((line) => line.split(/\s+/)).map(([digest, file]) => [file, digest]));
  const renew = `review it, then run node scripts/check-dependency-policy.mjs --pin`;
  for (const [file, digest] of changes) {
    if (!pins.has(file)) failures.push(`${file} differs from its crates.io release and is not in ${PINS}; ${renew}`);
    else if (pins.get(file) !== digest) failures.push(`${file} no longer matches the reviewed content pinned in ${PINS}; ${renew}`);
  }
  for (const file of pins.keys()) if (!changes.has(file)) failures.push(`${PINS} pins ${file}, which now equals its crates.io release (or is gone); run --pin`);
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
if (args[0] === '--pin') {
  const failures = [];
  const changes = await vendoredChanges(crates, failures);
  const lines = [...changes].sort(([a], [b]) => (a < b ? -1 : 1)).map(([file, digest]) => `${digest}  ${file}`);
  writeFileSync(join(ROOT, PINS), `# Reviewed differences of vendor/ copies from their crates.io releases: sha256 with CRLF read as LF.\n`
    + `# Regenerate after reviewing a vendor change: node scripts/check-dependency-policy.mjs --pin\n${lines.join('\n')}\n`);
  console.log(`Pinned ${lines.length} changed files of ${crates.length} vendored crates in ${PINS}.`);
  if (failures.length) console.error(failures.join('\n'));
} else if (args[0] === '--watch') {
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
  checkPins(await vendoredChanges(crates, failures), failures);
  if (failures.length) {
    console.error(`Dependency policy violations:\n${failures.join('\n')}`);
    process.exit(1);
  }
  console.log(`One version line per crate on ${TARGETS.length} targets (apart from ${ALLOWED.size} upstream-pinned crates); ${crates.length} vendored crates match crates.io apart from pinned changes.`);
}
