import { execFileSync } from 'node:child_process';
import { chmodSync, constants, copyFileSync, lstatSync, mkdirSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { desktopBundleResources } from './desktop-bundle-layout.mjs';

// Installed paths already used by the Linux package verifier.
const bundleResources = '_up_/resources';
const policyMember = '/usr/share/polkit-1/actions/com.polarisarch.polaris.privacy.policy';
const policySource = '../packaging/linux/deb/com.polarisarch.polaris.privacy.policy';
// These checkout inputs become fixed postinst/prerm members of the control archive.
const controlHooks = [
  ['postInstallScript', '../packaging/linux/deb/postinst'],
  ['preRemoveScript', '../packaging/linux/deb/prerm'],
];

// The product library component is the same productName compiled by app/build.rs.
function linuxBundleLibraryRoot({ productName }) {
  if (typeof productName !== 'string' || !productName.trim() || productName === '.' || productName === '..' ||
      /[/\\\x00-\x1f]/.test(productName)) {
    throw new Error('product.json productName must be a non-empty single path component');
  }
  return `usr/lib/${productName}`;
}

export function linuxBundleResourceRoot(config) {
  return `${linuxBundleLibraryRoot(config)}/${bundleResources}`;
}

export function copyLinuxFile(source, destination, mode) {
  const entry = lstatSync(source);
  if (!entry.isFile()) throw Error('Expected regular Linux source file: ' + source);
  mkdirSync(dirname(destination), { recursive: true });
  copyFileSync(source, destination, constants.COPYFILE_EXCL);
  chmodSync(destination, mode ?? (entry.mode & 0o111 ? 0o755 : 0o644));
}

function copyResource(source, destination) {
  if (lstatSync(source).isDirectory()) {
    for (const name of readdirSync(source)) copyResource(join(source, name), join(destination, name));
  } else copyLinuxFile(source, destination);
}

export function copyLinuxDataFiles(data, sourceDir, files) {
  for (const [member, source] of Object.entries(files)) {
    const parts = member.replace(/^\//, '').split('/');
    if (parts[0] !== 'usr' || parts.some(part => !part || part === '.' || part === '..')) {
      throw Error('Invalid Linux data file: ' + member);
    }
    copyLinuxFile(resolve(sourceDir, source), join(data, ...parts), 0o644);
  }
}

export function stageLinuxDesktop(app, data, sourceDir, config) {
  const { productName, bundle } = config;
  const executable = join(data, 'usr/bin/polaris');
  copyLinuxFile(app, executable, 0o755);
  assertNativeLinuxApp(executable);
  for (const source of desktopBundleResources(config, 'linux')) {
    const member = source.replace(/^\.\.\//, '_up_/').replace(/\/$/, '');
    if (member.split('/').some(part => !part || part === '.' || part === '..')) throw Error('Invalid Linux resource: ' + source);
    copyResource(resolve(sourceDir, source), join(data, linuxBundleLibraryRoot(config), member));
  }
  let largestIcon;
  let largestSize = 0;
  for (const source of bundle.icon.filter(path => path.endsWith('.png'))) {
    const dimensions = /\/(\d+)x(\d+)(@2x)?\.png$/.exec(source);
    if (!dimensions) throw Error('Expected a sized Polaris desktop icon: ' + source);
    const [, width, height, density = ''] = dimensions;
    const icon = join(data, 'usr/share/icons/hicolor', `${width}x${height}${density}`, 'apps/polaris.png');
    copyLinuxFile(resolve(sourceDir, source), icon, 0o644);
    if (width === height && Number(width) > largestSize) {
      largestSize = Number(width);
      largestIcon = icon;
    }
  }
  const desktop = join(data, 'usr/share/applications', `${productName}.desktop`);
  mkdirSync(dirname(desktop), { recursive: true });
  writeFileSync(desktop, `[Desktop Entry]\nCategories=Utility;\nComment=${bundle.shortDescription}\n` +
    `Exec=polaris\nStartupWMClass=polaris\nIcon=polaris\nName=${productName}\nTerminal=false\nType=Application\n`, { flag: 'wx' });
  chmodSync(desktop, 0o644);
  return { executable, largestIcon };
}

export function linuxDebBindingViolations(config) {
  const deb = config.bundle?.linux?.deb;
  const violations = controlHooks.filter(([key, source]) => deb?.[key] !== source)
    .map(([key, source]) => `bundle.linux.deb.${key} must use "${source}"`);
  if (deb?.files?.[policyMember] !== policySource) {
    violations.push(`bundle.linux.deb.files must bind "${policyMember}" to "${policySource}"`);
  }
  return violations;
}

export function linuxWebKitLibrary(name) {
  return /^lib(?:webkit2?gtk|javascriptcoregtk)-\d+\.\d+\.so(?:\.\d+)*$/.test(name);
}

export function assertNativeLinuxApp(path) {
  if (!lstatSync(path).isFile()) throw Error('Expected a regular Linux App executable');
  const libraries = execFileSync('readelf', ['-d', '--', path], {
    encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, LC_ALL: 'C' },
  });
  const webkit = [...libraries.matchAll(/\(NEEDED\)[^\r\n]*\[([^\]]+)\]/g)]
    .map(match => match[1]).find(linuxWebKitLibrary);
  if (webkit) throw Error('Linux App still requires WebKit: ' + webkit);
}
