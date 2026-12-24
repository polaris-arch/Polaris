import { spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import {
  chmodSync, constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync,
  rmSync, writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { desktopBundleResources } from './lib/desktop-bundle-layout.mjs';
import { readDesktopAppVersion, verifyDesktopAppVersion } from './lib/desktop-app-version.mjs';
import {
  macosBundleIconSource, macosBundleIconViolations, macosInfoLocalizationRows,
  macosInfoLocalizationViolations, macosInfoOverrideSource, macosInfoOverrideViolations,
} from './lib/macos-info-localizations.mjs';

const repository = fileURLToPath(new URL('../', import.meta.url));
const executable = 'polaris';
const plistTool = '/usr/bin/plutil';

function parsePlist(path, run) {
  const result = run(plistTool, ['-convert', 'json', '-o', '-', '--', path], { encoding: 'utf8' });
  if (result.status !== 0) throw Error('Could not read macOS plist: ' + basename(path), { cause: result.error });
  let value;
  try { value = JSON.parse(result.stdout); } catch { throw Error('Could not parse macOS plist: ' + basename(path)); }
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw Error('Expected a macOS plist dictionary');
  return value;
}

function regularFile(path) {
  const stat = lstatSync(path);
  if (!stat.isFile() || !stat.size) throw Error('Expected a nonempty regular macOS bundle file: ' + path);
  return stat;
}

function requireExecutable(path) {
  if (!(regularFile(path).mode & 0o111)) throw Error('macOS bundle executable lacks execute permission: ' + path);
}

function appLayout(root, run) {
  const sources = join(root, 'app');
  const config = JSON.parse(readFileSync(join(sources, 'product.json'), 'utf8'));
  const { bundle, identifier, productName } = config;
  const mac = bundle.macOS;
  const violations = [
    ...macosInfoLocalizationViolations(config),
    ...macosBundleIconViolations(config),
    ...macosInfoOverrideViolations(config),
  ];
  if (violations.length) throw Error(violations.join('\n'));
  const version = readDesktopAppVersion(root);
  verifyDesktopAppVersion(version, config);
  const productIdentifier = readFileSync(join(root, 'packaging/desktop-product-identifier.txt'), 'utf8').trim();
  if (identifier !== productIdentifier || !/^[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)+$/.test(identifier)) {
    throw Error('Configured CFBundleIdentifier differs from the desktop product identifier');
  }
  const icon = basename(macosBundleIconSource);
  const info = {
    CFBundleDevelopmentRegion: 'English',
    CFBundleDisplayName: productName,
    CFBundleExecutable: executable,
    CFBundleIdentifier: productIdentifier,
    CFBundleInfoDictionaryVersion: '6.0',
    CFBundleName: mac.bundleName ?? productName,
    CFBundlePackageType: 'APPL',
    CFBundleShortVersionString: version,
    CFBundleVersion: mac.bundleVersion ?? version,
    CSResourcesFileMapped: true,
    LSApplicationCategoryType: bundle.category,
    LSMinimumSystemVersion: mac.minimumSystemVersion,
    CFBundleIconFile: icon,
    LSRequiresCarbon: true,
    NSHighResolutionCapable: true,
    NSHumanReadableCopyright: bundle.copyright,
    ...parsePlist(join(sources, 'Info.plist'), run),
    ...parsePlist(resolve(sources, macosInfoOverrideSource), run),
  };
  if (info.CFBundleIdentifier !== productIdentifier || info.CFBundleExecutable !== executable ||
      !isDeepStrictEqual(info.CFBundleLocalizations, macosInfoLocalizationRows.map(row => row.locale))) {
    throw Error('macOS plist inputs changed the product identity, executable or localized languages');
  }
  const assets = [
    { source: macosBundleIconSource, destination: 'Resources/' + icon },
    ...macosInfoLocalizationRows.map(row => ({ ...row, mode: 0o644 })),
  ];
  return { info, assets, config, sources };
}

export function verifyMacosAppLayout(app, run = spawnSync, root = repository) {
  const { info, assets, sources } = appLayout(root, run);
  const contents = join(app, 'Contents');
  for (const directory of [app, contents, join(contents, 'MacOS'), join(contents, 'Resources')]) {
    if (!lstatSync(directory).isDirectory()) throw Error('Expected an owned macOS bundle directory: ' + directory);
  }
  const plist = join(contents, 'Info.plist');
  if (regularFile(plist).size > 1024 * 1024) throw Error('macOS bundle Info.plist is too large');
  const actual = parsePlist(plist, run);
  for (const [key, expected] of Object.entries(info)) {
    if (!isDeepStrictEqual(actual[key], expected)) throw Error('macOS bundle Info.plist differs at ' + key);
  }
  requireExecutable(join(contents, 'MacOS', executable));
  for (const { source, destination, mode } of assets) {
    const packaged = join(contents, destination);
    if (!lstatSync(dirname(packaged)).isDirectory()) throw Error('Redirected macOS bundle resource: ' + destination);
    const original = resolve(sources, source);
    regularFile(original);
    const packagedMode = regularFile(packaged).mode & 0o7777;
    if (mode !== undefined && process.platform !== 'win32' && packagedMode !== mode) {
      throw Error('macOS bundle resource has unexpected permissions: ' + destination);
    }
    if (!readFileSync(packaged).equals(readFileSync(original))) throw Error('macOS bundle resource differs: ' + destination);
  }
}

function copyResource(source, destination, mode) {
  const entry = lstatSync(source);
  if (entry.isDirectory()) {
    for (const name of readdirSync(source)) copyResource(join(source, name), join(destination, name));
    return;
  }
  // Empty bundled data files are valid. Links and special files cannot become resources.
  if (!entry.isFile()) throw Error('Expected a regular macOS bundle source: ' + source);
  mkdirSync(dirname(destination), { recursive: true });
  copyFileSync(source, destination, constants.COPYFILE_EXCL);
  if (mode !== undefined) chmodSync(destination, mode);
}

function signMacosApp(app, mac, sources, run, env) {
  const {
    APPLE_CERTIFICATE: certificate, APPLE_CERTIFICATE_PASSWORD: password,
    APPLE_SIGNING_IDENTITY: identitySetting, ...childEnv
  } = env;
  const requested = identitySetting ?? mac.signingIdentity;
  const imported = certificate !== undefined && password !== undefined;
  if (!imported && (requested == null || requested === '-')) return;
  if (requested != null && (typeof requested !== 'string' || !requested.trim())) {
    throw Error('Invalid macOS signing identity');
  }

  const command = (tool, args, error) => {
    const result = run(tool, args, { encoding: 'utf8', env: childEnv });
    if (result.status !== 0) throw Error(error);
    return result.stdout ?? '';
  };
  const codesign = (args, error) => command('/usr/bin/codesign', args, error);
  const sign = (identity, keychain) => {
    const args = ['--force', '--sign', identity];
    if (keychain) args.push('--keychain', keychain);
    if (mac.hardenedRuntime !== false) args.push('--options', 'runtime');
    if (mac.entitlements) args.push('--entitlements', resolve(sources, mac.entitlements));
    codesign([...args, app], 'Could not sign the macOS application with the selected identity');
    codesign(['--verify', '--deep', '--strict', '-R', '=anchor apple generic', app],
      'The staged macOS application failed Apple signature verification');
  };
  if (!imported) {
    sign(requested);
    return;
  }

  const p12 = Buffer.from(certificate, 'base64');
  if (!p12.length || requested === '-') throw Error('Invalid macOS certificate signing configuration');
  const staging = mkdtempSync(join(tmpdir(), 'polaris-macos-sign-'));
  const keychain = join(staging, 'signing.keychain-db');
  const certificateFile = join(staging, 'signing.p12');
  const keychainPassword = randomBytes(24).toString('hex');
  let created = false;
  const security = (args, error) => command('/usr/bin/security', args, error);
  try {
    writeFileSync(certificateFile, p12, { flag: 'wx', mode: 0o600 });
    security(['create-keychain', '-p', keychainPassword, keychain], 'Could not create the temporary macOS signing keychain');
    created = true;
    security(['unlock-keychain', '-p', keychainPassword, keychain], 'Could not unlock the temporary macOS signing keychain');
    security(['import', certificateFile, '-k', keychain, '-f', 'pkcs12', '-P', password, '-T', '/usr/bin/codesign'],
      'Could not import the macOS signing certificate');
    rmSync(certificateFile);
    security(['set-key-partition-list', '-S', 'apple-tool:,apple:', '-s', '-k', keychainPassword, keychain],
      'Could not grant codesign access to the temporary macOS signing key');
    const identities = security(['find-identity', '-v', '-p', 'codesigning', keychain],
      'Could not read the temporary macOS signing identity');
    const matching = [...identities.matchAll(/^\s*\d+\)\s+([a-fA-F0-9]{40})\s+"([^"\r\n]+)"\s*$/gm)]
      .filter(([, hash, name]) => requested == null || hash.toUpperCase() === requested.toUpperCase() || name.includes(requested));
    if (matching.length !== 1) throw Error('The imported certificate must provide one matching macOS signing identity');
    sign(matching[0][1], keychain);
  } finally {
    try {
      if (created || existsSync(keychain)) {
        security(['delete-keychain', keychain], 'Could not remove the temporary macOS signing keychain');
      }
    } finally {
      rmSync(staging, { recursive: true, force: true });
    }
  }
}

export function buildMacosApp(app, output, platform, { run = spawnSync, root = repository, env = process.env } = {}) {
  if (!['mac-arm64', 'mac-x64'].includes(platform)) throw Error('Unsupported macOS bundle platform');
  const { info, assets, config, sources } = appLayout(root, run);
  const resources = desktopBundleResources(config, platform);
  const mac = config.bundle.macOS;
  if (config.bundle.externalBin?.length || config.bundle.fileAssociations?.length || config.plugins?.['deep-link'] ||
      mac.frameworks?.length || Object.keys(mac.files).length !== macosInfoLocalizationRows.length) {
    throw Error('macOS package inputs changed beyond the standalone .app layout');
  }
  requireExecutable(app);
  const contents = join(output, `${config.productName}.app`, 'Contents');
  mkdirSync(dirname(output), { recursive: true });
  mkdirSync(output);
  try {
    copyResource(app, join(contents, 'MacOS', executable));
    for (const { source, destination, mode } of assets) {
      copyResource(resolve(sources, source), join(contents, destination), mode);
    }
    for (const source of resources) {
      const destination = source.replace(/^\.\.\//, '_up_/').replace(/\/$/, '');
      if (destination.split('/').some(part => !part || part === '.' || part === '..')) {
        throw Error('Invalid macOS bundle resource: ' + source);
      }
      copyResource(resolve(sources, source), join(contents, 'Resources', destination));
    }
    const plist = join(contents, 'Info.plist');
    const result = run(plistTool, ['-convert', 'xml1', '-o', plist, '-'], { input: JSON.stringify(info), encoding: 'utf8' });
    if (result.status !== 0) throw Error('Could not write macOS bundle Info.plist', { cause: result.error });
    const bundle = dirname(contents);
    signMacosApp(bundle, mac, sources, run, env);
    return bundle;
  } catch (error) {
    rmSync(output, { recursive: true });
    throw error;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.platform !== 'darwin' || process.argv.length !== 5) {
    throw Error('Usage on macOS: node scripts/build-macos-app.mjs APP NEW_BUNDLE_DIR mac-arm64|mac-x64');
  }
  const [, , app, output, platform] = process.argv;
  buildMacosApp(resolve(app), resolve(output), platform);
}
