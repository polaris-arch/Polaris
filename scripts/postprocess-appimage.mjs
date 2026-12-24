/**
 * Finalize the native AppDir after linuxdeploy. Use the host Wayland libraries
 * alongside host Mesa/EGL and keep GIO modules with bundled GLib.
 * Restore the verified Core payload and inspect the final filesystem before publication.
 */

import {
  chmodSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
  unlinkSync,
} from 'fs';
import { spawnSync } from 'child_process';
import { createHash } from 'crypto';
import { tmpdir } from 'os';
import { basename, dirname, join, relative, resolve, sep } from 'path';
import { fileURLToPath } from 'url';
import { verifyCronetPayload } from './lib/cronet-payload.mjs';
import { assertNativeLinuxApp, linuxBundleResourceRoot, linuxWebKitLibrary } from './lib/linux-deb-layout.mjs';
import { loadReleaseContract } from './desktop-core/release-consumer.mjs';

export const APPIMAGE_HOST_WAYLAND_LIBS = Object.freeze([
  'libwayland-client.so.0',
  'libwayland-cursor.so.0',
  'libwayland-egl.so.1',
  'libwayland-server.so.0',
]);

const GIO_EXTRA_PREFIX = 'export GIO_EXTRA_MODULES=';
const GIO_DIR_PREFIX = 'export GIO_MODULE_DIR=';
const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
function appImageMembers(sourceRoot) {
  const config = JSON.parse(readFileSync(regularMember(sourceRoot, 'app/product.json'), 'utf8'));
  const root = `${linuxBundleResourceRoot(config)}/linux`;
  return { core: `${root}/sing-box`, cronet: `${root}/libcronet.so`,
    helper: `${root}/polaris-helper`, manifest: `${root}/core-manifest.json` };
}

function regularMember(root, member) {
  let path = resolve(root);
  if (!lstatSync(path).isDirectory()) throw new Error(`拒绝非目录或软链根：${path}`);
  const parts = member.split('/');
  if (parts.some((part) => !part || part === '.' || part === '..')) throw new Error(`非法成员路径：${member}`);
  for (const [index, part] of parts.entries()) {
    path = join(path, part);
    const stat = lstatSync(path);
    if (index < parts.length - 1 ? !stat.isDirectory() : !stat.isFile()) {
      throw new Error(`拒绝非普通文件/目录或软链成员：${path}`);
    }
  }
  return path;
}

function identity(path) {
  return { sha256: createHash('sha256').update(readFileSync(path)).digest('hex'), mode: lstatSync(path).mode & 0o7777 };
}

// Restore both canonical seeds before repacking. Cronet's fixed source library
// has only system NEEDED entries and no RPATH/RUNPATH; no transform is allowed.
// Validate all inputs before replacement and bind final SquashFS bytes to these
// source identities, never to a processed AppDir or an unchanged GNU Build ID.
export function restoreCoreSeed(appDir, sourceRoot = ROOT) {
  return restoreCoreSeedAt(appDir, sourceRoot, appImageMembers(sourceRoot));
}

function restoreCoreSeedAt(appDir, sourceRoot, { core, cronet, helper, manifest: installed }) {
  const source = regularMember(sourceRoot, 'resources/linux/sing-box');
  const target = regularMember(appDir, core);
  const cronetSource = regularMember(sourceRoot, 'resources/linux/libcronet.so');
  const cronetTarget = regularMember(appDir, cronet);
  const helperSource = regularMember(sourceRoot, 'resources/linux/polaris-helper');
  const helperTarget = regularMember(appDir, helper);
  const installationSource = regularMember(sourceRoot, 'resources/linux/core-manifest.json');
  const installationTarget = regularMember(appDir, installed);
  const manifest = JSON.parse(readFileSync(regularMember(sourceRoot, 'app/core-manifest.json'), 'utf8'));
  const contract = loadReleaseContract(sourceRoot, manifest);
  const verifiedCronet = verifyCronetPayload(cronetSource, cronetSource, 'linux', contract);
  const matches = new Map([['sing-box', []], ['libcronet.so', []], ['polaris-helper', []]]);
  const visit = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (matches.has(entry.name)) matches.get(entry.name).push(path);
      if (entry.isDirectory()) visit(path);
    }
  };
  visit(appDir);
  for (const [name, wanted] of [['sing-box', target], ['libcronet.so', cronetTarget], ['polaris-helper', helperTarget]]) {
    const found = matches.get(name);
    if (found.length !== 1 || found[0] !== wanted) throw new Error(`AppDir ${name} 成员必须唯一且位于 ${wanted}`);
  }
  const expected = identity(source);
  if ((expected.mode & 0o111) === 0) throw new Error('源内核不可执行');
  const cronetIdentity = { sha256: verifiedCronet.sha256, mode: verifiedCronet.mode };
  const helperIdentity = identity(helperSource), installationIdentity = identity(installationSource);
  const installation = JSON.parse(readFileSync(installationSource));
  if (installation.core?.helperSha256 !== helperIdentity.sha256) throw new Error('source helper differs from compiled installation pin');
  if (!readFileSync(installationSource).equals(readFileSync(installationTarget))) throw new Error('AppDir installation manifest differs from compiled input');
  const seeds = [[source, target, expected], [cronetSource, cronetTarget, cronetIdentity],
    [helperSource, helperTarget, helperIdentity]];
  const staging = mkdtempSync(join(dirname(target), '.core-seed-'));
  try {
    for (const [input, output, wanted] of seeds) {
      const copy = join(staging, basename(output));
      copyFileSync(input, copy); chmodSync(copy, wanted.mode);
      if (JSON.stringify(identity(copy)) !== JSON.stringify(wanted)) throw new Error('源种子副本 SHA/权限不符');
    }
    for (const [, output, wanted] of seeds) {
      renameSync(join(staging, basename(output)), output); // no write through former hardlinks
      if (JSON.stringify(identity(output)) !== JSON.stringify(wanted)) throw new Error('AppDir 种子 SHA/权限不符');
    }
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
  verifyCronetPayload(cronetSource, cronetTarget, 'linux', contract);
  return { [core]: expected, [cronet]: cronetIdentity, [helper]: helperIdentity, [installed]: installationIdentity };
}

// A magic occurrence alone is not proof. Use overlapping blocks so readers
// bound to a retained descriptor can search without buffering the carrier.
export function appImageFilesystems(length, read, valid) {
  const offsets = [];
  const blockSize = 64 * 1024;
  for (let start = 0; start < length; start += blockSize) {
    const bytes = read(start, Math.min(blockSize + 3, length - start));
    for (let at = bytes.indexOf('hsqs'); at >= 0 && at < blockSize; at = bytes.indexOf('hsqs', at + 4)) {
      if (valid(start + at)) offsets.push(start + at);
    }
  }
  return offsets;
}

// Read SquashFS with a host tool, never execute the AppImage runtime.
export function verifyAppImageMembers(artifact, expected, unsquashfs = 'unsquashfs') {
  if (!lstatSync(artifact).isFile()) throw new Error('AppImage 必须是普通文件，不能为软链');
  const bytes = readFileSync(artifact);
  const offsets = appImageFilesystems(bytes.length, (at, count) => bytes.subarray(at, at + count), offset => {
    const probe = spawnSync(unsquashfs, ['-s', '-offset', String(offset), artifact], { encoding: 'utf8' });
    if (probe.error) throw probe.error;
    return probe.status === 0;
  });
  if (offsets.length !== 1) throw new Error(`AppImage 应恰有一个有效 SquashFS，实为 ${offsets.length}`);
  const listing = spawnSync(unsquashfs, ['-l', '-offset', String(offsets[0]), artifact], {
    encoding: 'utf8', maxBuffer: 8 * 1024 * 1024,
  });
  if (listing.error) throw listing.error;
  const members = listing.stdout.split(/\r?\n/);
  if (listing.status !== 0 || !members.includes('squashfs-root')) {
    throw Error('Could not read the final AppImage inventory');
  }
  const retired = members
    .filter(line => /^squashfs-root\/usr\/lib(?:64|exec)?\//.test(line))
    .find(line => line.split('/').some(isRetiredWebComponent));
  if (retired) throw Error('AppImage contains a WebKit component: ' + retired);
  const work = mkdtempSync(join(tmpdir(), 'polaris-appimage-payload-'));
  try {
    const extracted = join(work, 'payload');
    // Read the archive modes literally inside this private mkdtemp directory.
    // Keep the caller's umask and pass all paths as arguments, never as shell text.
    const run = spawnSync('/bin/sh', ['-c', 'umask 000; exec "$@"', 'sh', unsquashfs,
      '-no-progress', '-processors', '1', '-no-wildcards', '-offset', String(offsets[0]),
      '-d', extracted, artifact, ...Object.keys(expected),
    ], { encoding: 'utf8', maxBuffer: 1024 * 1024 });
    if (run.error) throw run.error;
    if (run.status !== 0) throw new Error(`AppImage 精确成员提取失败：${run.stderr.trim()}`);
    for (const [member, wanted] of Object.entries(expected)) {
      const actual = identity(regularMember(extracted, member));
      if (actual.sha256 !== wanted.sha256 || actual.mode !== wanted.mode) {
        throw new Error(`AppImage 实际成员 SHA/权限不符：${member}`);
      }
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

function isRetiredWebComponent(name) {
  return linuxWebKitLibrary(name) || ['webkit2gtk-4.1', 'WebKitNetworkProcess', 'WebKitWebProcess',
    'libwebkit2gtkinjectedbundle.so'].includes(name);
}

function exportLines(source, prefix) {
  return source
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.startsWith(prefix));
}

/**
 * 返回 AppDir 运行时兼容契约的全部违反；后处理脚本与 verify-packaging 共用，避免两份判据漂移。
 */
export function appImageRuntimeViolations(appDir) {
  const violations = [];
  const libDir = join(appDir, 'usr', 'lib');
  for (const name of APPIMAGE_HOST_WAYLAND_LIBS) {
    if (existsSync(join(libDir, name))) {
      violations.push(`AppDir 仍捆绑 ${name}（会与新宿主 Mesa/EGL 混用）`);
    }
  }

  const hook = join(appDir, 'apprun-hooks', 'linuxdeploy-plugin-gtk.sh');
  if (!existsSync(hook)) {
    violations.push(`缺 GTK AppRun hook：${hook}`);
    return violations;
  }
  return violations.concat(gtkHookViolations(appDir, readFileSync(hook, 'utf8')));
}

function gtkHookViolations(appDir, source) {
  const violations = [];
  if (exportLines(source, 'export GDK_BACKEND=').length > 0) {
    violations.push('GTK hook 覆盖了宿主 GDK_BACKEND');
  }
  const extra = exportLines(source, GIO_EXTRA_PREFIX);
  const moduleDir = exportLines(source, GIO_DIR_PREFIX);
  if (extra.length > 1) violations.push(`GIO_EXTRA_MODULES export 应至多有 1 条，实为 ${extra.length} 条`);
  if (moduleDir.length !== 1) violations.push(`GIO_MODULE_DIR export 应恰有 1 条，实为 ${moduleDir.length} 条`);
  if (moduleDir.length === 1) {
    const moduleRhs = moduleDir[0].slice(GIO_DIR_PREFIX.length);
    if (extra.length === 1) {
      const extraRhs = extra[0].slice(GIO_EXTRA_PREFIX.length);
      if (extraRhs !== moduleRhs) {
        violations.push(`GIO_MODULE_DIR 必须与 bundled GIO_EXTRA_MODULES 指向同一目录：${moduleRhs} != ${extraRhs}`);
      }
    }
    const unquoted = moduleRhs.replace(/^(["'])(.*)\1$/, '$2');
    if (!unquoted.startsWith('$APPDIR/')) {
      violations.push(`GIO_MODULE_DIR 必须锚在 $APPDIR 内，实为 ${moduleRhs}`);
    } else {
      const resolved = resolve(join(appDir, unquoted.slice('$APPDIR/'.length)));
      const inside = (root, path) => {
        const rel = relative(root, path);
        return rel !== '..' && !rel.startsWith(`..${sep}`) && !rel.startsWith(sep);
      };
      if (!inside(resolve(appDir), resolved)) {
        violations.push(`GIO_MODULE_DIR 必须锚在 $APPDIR 内，实为 ${moduleRhs}`);
      } else if (!existsSync(resolved) || !statSync(resolved).isDirectory()) {
        violations.push(`GIO_MODULE_DIR 指向的 bundled 目录不存在：${resolved}`);
      } else if (!inside(realpathSync(appDir), realpathSync(resolved))) {
        violations.push(`GIO_MODULE_DIR 必须锚在 $APPDIR 内，实为 ${moduleRhs}`);
      }
    }
  }
  return violations;
}

// On merged-/usr builds linuxdeploy can miss the dpkg owner of a /lib alias.
// Use the build host's notices only for libraries actually kept in this AppDir.
function copyMissingLibraryNotices(appDir) {
  if (!existsSync('/var/lib/dpkg/status')) return;
  const libs = new Set(readdirSync(join(appDir, 'usr/lib')));
  const query = spawnSync('dpkg-query', ['--search', '*/lib/x86_64-linux-gnu/*.so.*'], { encoding: 'utf8' });
  if (query.error) throw query.error;
  for (const line of query.stdout.split('\n')) {
    const match = /^([^: ]+)(?::amd64)?: (?:\/usr)?\/lib\/x86_64-linux-gnu\/([^/]+)$/.exec(line);
    if (!match || !libs.has(match[2])) continue;
    const source = join('/usr/share/doc', match[1], 'copyright');
    const dest = join(appDir, source);
    if (existsSync(dest) || !existsSync(source)) continue;
    mkdirSync(dirname(dest), { recursive: true });
    copyFileSync(source, dest);
    console.log('Added package notice for ' + match[2] + ' from ' + source);
  }
}

// Finalize the staged AppDir and publish only the verified output. The file at
// artifact is a destination, so this also works before any image has been emitted.
export function finalizeAppImage({ appDir, artifact, tool, arch }, sourceRoot = ROOT) {
  if (!existsSync(tool) || !lstatSync(tool).isFile()) throw new Error(`AppImage 输出插件不存在：${tool}`);
  const runtime = join(dirname(tool), `runtime-${arch}`);
  if (!lstatSync(runtime).isFile()) throw new Error(`AppImage runtime 必须是普通文件：${runtime}`);
  // Use the same installed resource root as the App.
  const paths = appImageMembers(sourceRoot);
  // Reject an inconsistent staged resource layout before patching it or invoking a tool.
  for (const member of Object.values(paths)) regularMember(appDir, member);
  const appMember = 'usr/bin/polaris';
  const app = regularMember(appDir, appMember);
  assertNativeLinuxApp(app);
  // appimagetool locates AppStream metadata by the root link's basename. Keep
  // the actual launcher under usr/share/applications and its desktop ID intact.
  const launcher = join(appDir, 'Polaris.desktop');
  if (existsSync(launcher)) renameSync(launcher, join(appDir, 'com.polarisarch.polaris.desktop'));
  const libDir = join(appDir, 'usr', 'lib');
  for (const name of APPIMAGE_HOST_WAYLAND_LIBS) {
    const path = join(libDir, name);
    if (existsSync(path)) {
      if (lstatSync(path).isDirectory()) throw new Error(`拒绝删除非文件的冲突项：${path}`);
      unlinkSync(path);
      console.log(`removed: ${path}`);
    }
  }
  copyMissingLibraryNotices(appDir);

  const violations = appImageRuntimeViolations(appDir);
  if (violations.length > 0) throw new Error(`AppDir 兼容契约未成立：\n  - ${violations.join('\n  - ')}`);
  const members = restoreCoreSeedAt(appDir, sourceRoot, paths);
  members[appMember] = identity(app);
  console.log(`AppDir canonical seeds: core SHA256=${members[paths.core].sha256}; Cronet SHA256=${members[paths.cronet].sha256}; policy=original-bytes`);

  const temporary = join(dirname(artifact), `.${basename(artifact)}.postprocess.AppImage`);
  if (existsSync(temporary)) throw new Error(`拒绝覆盖上次失败残件：${temporary}`);
  try {
    const run = spawnSync(tool, [`--appdir=${appDir}`], {
      env: {
        ...process.env,
        APPIMAGE_EXTRACT_AND_RUN: '1',
        ARCH: arch,
        LDAI_OUTPUT: temporary,
        LDAI_RUNTIME_FILE: runtime,
      },
      stdio: 'inherit',
    });
    if (run.error) throw run.error;
    if (run.status !== 0) throw new Error(`AppImage 重封失败：输出插件退出码 ${run.status}`);
    if (!existsSync(temporary) || !lstatSync(temporary).isFile() || statSync(temporary).size < 1024 * 1024) {
      throw new Error(`AppImage 重封结果缺失或异常小：${temporary}`);
    }
    verifyAppImageMembers(temporary, members);
    console.log('AppImage payload: App, Core, Cronet, Helper and installation manifest verified');
    renameSync(temporary, artifact);
  } finally {
    if (existsSync(temporary)) unlinkSync(temporary);
  }
  console.log(`ok: AppImage host graphics compatibility → ${artifact} (${statSync(artifact).size} bytes)`);
}
