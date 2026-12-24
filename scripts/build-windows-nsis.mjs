#!/usr/bin/env node
// Compile the Windows carrier around the already-built native executable.
import { execFileSync } from 'node:child_process';
import { desktopBundleResources } from './lib/desktop-bundle-layout.mjs';
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { basename, isAbsolute, join, resolve, toNamespacedPath, win32 } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const configRoot = join(root, 'app');
const json = path => JSON.parse(readFileSync(path, 'utf8'));
const file = path => lstatSync(toNamespacedPath(path)).isFile();

function literal(value) {
  if (typeof value !== 'string' || /["\r\n\0]/.test(value)) throw Error('Invalid NSIS string');
  if (value.includes('${')) throw Error('NSIS preprocessor substitution in literal');
  return value.replaceAll('$', '$$');
}

function localResources(base) {
  const resources = Object.create(null);
  const add = (name, path) => {
    const info = lstatSync(toNamespacedPath(path));
    if (info.isDirectory()) {
      for (const child of readdirSync(toNamespacedPath(path))) add(name + '/' + child, join(path, child));
    } else if (info.isFile()) {
      resources[name] = path;
    } else {
      throw Error('NSIS resource is not a regular file: ' + path);
    }
  };
  for (const entry of desktopBundleResources(base, 'win')) {
    if (entry !== 'core-manifest.json' && !/^\.\.\/(?!\.\.\/)[^*?]+$/.test(entry)) {
      throw Error('Unexpected Windows resource: ' + entry);
    }
    add(entry.replace(/^\.\.\//, '_up_/').replace(/\/$/, ''), resolve(configRoot, entry));
  }
  return resources;
}

export function windowsNsisCompiler(env = process.env) {
  const hasRoot = Boolean(env.NSIS_PATH);
  if (hasRoot && !isAbsolute(env.NSIS_PATH)) throw Error('NSIS_PATH must be absolute');
  if (process.platform === 'win32' && !hasRoot) throw Error('Pinned NSIS_PATH is required on Windows');
  return hasRoot ? join(env.NSIS_PATH, process.platform === 'win32' ? 'makensis.exe' : 'makensis') : 'makensis';
}

export function renderWindowsNsis(app, installer, resources, base = json(join(configRoot, 'product.json'))) {
  const { productName, version, identifier, bundle } = base;
  const options = bundle.windows.nsis;
  const windowsVersion = /^([0-9]+\.[0-9]+\.[0-9]+)(?:[-+].*)?$/.exec(version)?.[1];
  if (!windowsVersion || windowsVersion.split('.').some(part => Number(part) > 65535)
    || options.installMode !== 'currentUser' || bundle.windows.allowDowngrades !== false
    || options.languages.join(',') !== 'English,SimpChinese,TradChinese,Russian,Farsi') {
    throw Error('Unsupported Windows installer configuration');
  }
  const cleaner = resources['_up_/resources/win/polaris-helper-setup.exe'];
  if (!cleaner || !resources['core-manifest.json']) throw Error('Missing required native NSIS resources');
  const definitions = {
    PRODUCTNAME: productName, VERSION: version, VERSIONWITHBUILD: windowsVersion + '.0',
    BUNDLEID: identifier, MANUFACTURER: bundle.publisher, COPYRIGHT: bundle.copyright,
    MAINBINARYNAME: 'polaris', MAINBINARYSRCPATH: app, INSTALLERPATH: installer,
    POLARIS_NATIVE_CLEANER_PAYLOAD: cleaner, INSTALLMODE: 'currentUser',
    STARTMENUFOLDER: options.startMenuFolder, INSTALLERICON: resolve(configRoot, options.installerIcon),
    POLARIS_HOOKS: resolve(configRoot, options.installerHooks),
    POLARIS_FARSI: resolve(configRoot, options.customLanguageFiles.Farsi),
    POLARIS_MESSAGES: join(root, 'packaging/windows/installer-messages.nsh'),
    POLARIS_SHELL: join(root, 'packaging/windows/installer-shell.nsh'),
    POLARIS_VERSION_ORDER: join(root, 'packaging/windows/installer-version.nsh'),
  };
  const members = Object.entries(resources).sort(([left], [right]) => left < right ? -1 : left > right ? 1 : 0);
  const lowerNames = new Set(), directories = new Set();
  for (const [name, source] of members) {
    const folded = name.toLowerCase();
    if (!isAbsolute(source) || /[*?]/.test(source) || lowerNames.has(folded) || !/^(core-manifest\.json|_up_\/.+)$/.test(name)
      || name.split('/').some(part => !part || part === '.' || part === '..' || /[\\:*?"<>|\r\n\0]/.test(part))
      || !file(source)) {
      throw Error('Invalid NSIS resource member: ' + name);
    }
    lowerNames.add(folded);
    for (let parent = win32.dirname(name); parent !== '.'; parent = win32.dirname(parent)) {
      directories.add(parent);
    }
  }
  const target = name => '$INSTDIR\\' + literal(name.replaceAll('/', '\\'));
  const createDirs = [...directories].map(name => `  CreateDirectory "${target(name)}"`).join('\n');
  const install = members.map(([name, path]) => `  File /a "/oname=${literal(name.replaceAll('/', '\\'))}" "${literal(path)}"`).join('\n');
  const uninstall = [
    ...members.map(([name]) => `  Delete "${target(name)}"`),
    ...[...directories].sort((a, b) => b.length - a.length).map(name => `  RMDir "${target(name)}"`),
  ].join('\n');
  const template = readFileSync(join(root, 'packaging/windows/installer.nsi'), 'utf8');
  const prefix = Object.entries(definitions).map(([name, value]) => `!define ${name} "${literal(value)}"`).join('\n');
  return prefix + '\n' + template.replace('@RESOURCE_DIRECTORIES@', () => createDirs)
    .replace('@INSTALL_RESOURCES@', () => install).replace('@UNINSTALL_RESOURCES@', () => uninstall);
}

export async function buildWindowsNsis(app, outputDir, {
  resources,
  run = (command, args) => execFileSync(command, args, { stdio: 'inherit' }),
} = {}) {
  app = resolve(app);
  outputDir = resolve(outputDir);
  if (basename(app) !== 'polaris.exe' || !file(app)) throw Error('Expected a native polaris.exe');
  const base = json(join(configRoot, 'product.json'));
  const compiler = windowsNsisCompiler();
  const installer = join(outputDir, `Polaris_${base.version}_x64-setup.exe`);
  const script = join(outputDir, 'installer.nsi');
  const text = renderWindowsNsis(app, installer, resources ?? localResources(base), base);
  mkdirSync(toNamespacedPath(outputDir), { recursive: true });
  if (existsSync(toNamespacedPath(installer))) throw Error('Windows installer output already exists: ' + installer);
  writeFileSync(toNamespacedPath(script), '\uFEFF' + text, { flag: 'wx' });
  await run(compiler, [script]);
  if (!file(installer)) throw Error('NSIS did not produce the installer: ' + installer);
  return { installer, script };
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  if (process.argv.length !== 4) throw Error('Usage: node scripts/build-windows-nsis.mjs <polaris.exe> <output-dir>');
  await buildWindowsNsis(process.argv[2], process.argv[3]);
}
