#!/usr/bin/env node
// Local acceptance installer for one desktop platform, so a change can be installed on
// test machines without waiting for package.yml. Light build (lto=off, codegen-units=16):
// the output is for acceptance only, never for distribution, and replaces no CI gate.
//   node scripts/local-package.mjs --platform=linux|win   Linux host (win cross-builds via cargo-xwin)
//   node scripts/local-package.mjs --platform=mac-arm64   Apple silicon macOS host
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync } from 'node:fs';
import { delimiter, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyPackagedRelease } from './desktop-core/release-consumer.mjs';
import { verifyRetiredBrandSource } from './retired-brand-source.mjs';
import { readDesktopAppVersion, verifyDesktopAppVersion } from './lib/desktop-app-version.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const legs = {
  linux: { host: 'linux', output: 'deb', helper: 'polaris-helper' },
  win: { host: 'linux', output: 'nsis', helper: 'polaris-helper.exe', target: 'x86_64-pc-windows-msvc' },
  'mac-arm64': { host: 'darwin', output: 'macos', helper: 'polaris-helper', target: 'aarch64-apple-darwin' },
};
const digest = path => createHash('sha256').update(readFileSync(path)).digest('hex');

export function macSigningMode(configuredIdentity, env) {
  const identity = env.APPLE_SIGNING_IDENTITY ?? configuredIdentity;
  if (env.APPLE_CERTIFICATE !== undefined && env.APPLE_CERTIFICATE_PASSWORD !== undefined) return 'certificate';
  if (typeof identity === 'string') return identity === '-' ? 'ad-hoc' : 'certificate';
}

export async function bundleLocalNativeApp(platform, leg, release, run, macSigning) {
  const win = platform === 'win';
  const target = leg.target ? ['--target', leg.target] : [];
  // cargo-xwin and the Windows build scripts suppress opposite default UCRT
  // libraries. Keep the explicit archive in the App link step.
  const link = win ? ['--config', `target.${leg.target}.rustflags=["-C","link-arg=libucrt.lib"]`] : [];
  run('cargo', [...(win ? ['xwin'] : []), 'build', '--release', '--locked', '-p', 'polaris', '--bin', 'polaris', ...target, ...link]);

  // Publish a complete staged carrier only after verifying its input bytes.
  const name = win ? 'polaris.exe' : 'polaris';
  const app = join(release, name);
  const first = digest(app);
  const stage = mkdtempSync(join(release, '.local-bundle-'));
  let keepStage = false;
  try {
    const stagedApp = join(stage, name);
    copyFileSync(app, stagedApp, constants.COPYFILE_EXCL);
    const stagedBundle = join(stage, leg.output);
    if (platform === 'mac-arm64') {
      run('node', ['scripts/build-macos-app.mjs', stagedApp, stagedBundle, platform]);
      const signedApp = join(stagedBundle, 'Polaris.app');
      const nested = ['scripts/macos-nested-code.mjs', signedApp, `resources/${platform}/sing-box`];
      if (macSigning !== 'certificate') {
        if (digest(join(signedApp, 'Contents/MacOS/polaris')) !== first) {
          throw Error('Local macOS bundle executable differs from the first Cargo build');
        }
        run('node', nested);
        run('codesign', ['--force', '--deep', '--sign', '-', '--timestamp=none', signedApp]);
        run('codesign', ['--verify', '--deep', '--strict', signedApp]);
      }
      // Explicit Apple signatures are already verified by the macOS builder.
      run('node', nested);
    } else {
      run('node', [win ? 'scripts/build-windows-nsis.mjs' : 'scripts/build-linux-deb.mjs', stagedApp, stagedBundle]);
    }
    if (digest(app) !== first || digest(stagedApp) !== first) throw Error('Local bundle App differs from the first Cargo build');
    if (!lstatSync(stagedBundle).isDirectory()) throw Error('Local bundle output is not a directory');
    const bundle = join(release, 'bundle', leg.output);
    const previous = join(stage, 'previous-bundle');
    mkdirSync(dirname(bundle), { recursive: true });
    if (existsSync(bundle)) renameSync(bundle, previous);
    try { renameSync(stagedBundle, bundle); }
    catch (error) {
      if (existsSync(previous)) {
        keepStage = true;
        renameSync(previous, bundle);
        keepStage = false;
      }
      throw error;
    }
    return bundle;
  } finally { if (!keepStage) rmSync(stage, { recursive: true }); }
}

async function main() {
  const platform = /^--platform=(.+)$/.exec(process.argv[2] ?? '')?.[1];
  const leg = legs[platform];
  if (process.argv.length !== 3 || leg?.host !== process.platform) {
    throw Error('Usage: --platform=linux|win on a Linux host, --platform=mac-arm64 on a macOS host');
  }
  verifyRetiredBrandSource(root);
  const bundleConfig = JSON.parse(readFileSync(join(root, 'app/product.json'), 'utf8'));
  verifyDesktopAppVersion(readDesktopAppVersion(root), bundleConfig);
  const env = { ...process.env, CARGO_PROFILE_RELEASE_LTO: 'off', CARGO_PROFILE_RELEASE_CODEGEN_UNITS: '16' };
  const run = (command, args, environment = {}) =>
    execFileSync(command, args, { cwd: root, env: { ...env, ...environment }, stdio: 'inherit' });
  const read = (command, args) => execFileSync(command, args, { cwd: root, env, encoding: 'utf8' }).trim();
  // package.yml injects one github.sha into helper, cleaner and App alike.
  env.POLARIS_BUILD_ID = read('git', ['rev-parse', 'HEAD']);
  const protoc = /^bin 目录：(.+)$/m.exec(read('node', ['scripts/fetch-protoc.mjs']))?.[1];
  if (!protoc) throw Error('fetch-protoc.mjs did not report its bin directory');
  env.PATH = protoc + delimiter + env.PATH;

  const res = `resources/${platform}`;
  // fetch-core spends ten anonymous GitHub API requests (60/hour per IP) even when resources are current,
  // so it only runs when the offline receipt and pinned-byte check that identity preparation repeats fails.
  try {
    verifyPackagedRelease(root, JSON.parse(readFileSync(join(root, 'app/core-manifest.json'), 'utf8')), platform,
      join(root, res, platform === 'win' ? 'sing-box.exe' : 'sing-box'));
  } catch { run('node', ['scripts/fetch-core.mjs', `--platform=${platform}`]); }
  run('node', ['scripts/fetch-dashboard.mjs']);
  mkdirSync(join(root, 'resources/data'), { recursive: true });
  // An earlier local package leaves its identity and helpers here; package.yml starts without them.
  for (const name of ['core-manifest.json', leg.helper, 'polaris-helper-setup.exe']) rmSync(join(root, res, name), { force: true });
  const target = leg.target ? ['--target', leg.target] : [];
  const cargoTarget = JSON.parse(read('cargo', ['metadata', '--locked', '--no-deps', '--format-version=1'])).target_directory;
  const out = join(cargoTarget, ...[leg.target, 'release'].filter(Boolean));
  const cargo = (crate, bin) => run('cargo', [...(platform === 'win' ? ['xwin'] : []), 'build', '--release', '-p', crate, '--bin', bin, ...target]);

  cargo('polaris-helper', 'polaris-helper');
  copyFileSync(join(out, leg.helper), join(root, res, leg.helper));
  if (platform === 'mac-arm64') {
    const helper = `${res}/${leg.helper}`;
    try { run('codesign', ['--verify', '--strict', helper]); } catch { run('codesign', ['--force', '--sign', '-', '--timestamp=none', helper]); }
    run('codesign', ['--verify', '--strict', helper]);
  }
  if (platform === 'win') {
    env.POLARIS_WINDOWS_INSTALL_ANCHOR = read('node', ['scripts/prepare-core-identity.mjs', '--platform=win', '--mode=maintenance-anchor', `--helper-binary=${res}/${leg.helper}`]);
    cargo('polaris-windows-cleaner', 'polaris-helper-setup');
    copyFileSync(join(out, 'polaris-helper-setup.exe'), join(root, res, 'polaris-helper-setup.exe'));
  }
  run('node', ['scripts/prepare-core-identity.mjs', `--platform=${platform}`]);
  env.POLARIS_CORE_IDENTITY_FILE = join(root, res, 'core-manifest.json');
  if (platform === 'mac-arm64') env.MACOSX_DEPLOYMENT_TARGET = bundleConfig.bundle.macOS.minimumSystemVersion;
  const macSigning = platform === 'mac-arm64' ? macSigningMode(bundleConfig.bundle.macOS.signingIdentity, env) : undefined;
  const bundle = await bundleLocalNativeApp(platform, leg, out, run, macSigning);
  run('node', ['scripts/prepare-core-identity.mjs', `--platform=${platform}`, '--mode=verify']);

  if (platform === 'win') {
    // package.yml PKG-3: every shipped executable links the CRT statically.
    for (const exe of [join(out, 'polaris.exe'), join(root, res, leg.helper), join(root, res, 'polaris-helper-setup.exe')]) {
      if (/msvcp140|vcruntime140/i.test(readFileSync(exe, 'latin1'))) throw Error(`${exe} imports the dynamic VC++ runtime`);
    }
  }
  for (const name of readdirSync(bundle)) console.log(relative(root, join(bundle, name)));
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
