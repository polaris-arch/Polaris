import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync, createReadStream, lstatSync, mkdirSync,
  readFileSync, readdirSync, renameSync, rmSync, writeFileSync,
} from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { readDesktopAppVersion } from './lib/desktop-app-version.mjs';
import { copyLinuxDataFiles, copyLinuxFile, linuxDebBindingViolations, stageLinuxDesktop } from './lib/linux-deb-layout.mjs';

const appRoot = fileURLToPath(new URL('../', import.meta.url));
const architectures = { x64: 'amd64', arm64: 'arm64', ia32: 'i386', riscv64: 'riscv64' };

async function controlData(data) {
  let bytes = 0;
  const checksums = [];
  const entries = readdirSync(data, { recursive: true, withFileTypes: true });
  for (const entry of entries.sort((a, b) => join(a.parentPath, a.name).localeCompare(join(b.parentPath, b.name), 'en'))) {
    const path = join(entry.parentPath, entry.name);
    const member = relative(data, path);
    if (/[\\\r\n]/.test(member)) throw Error('Unsupported Debian member path: ' + member);
    bytes += lstatSync(path).size;
    if (entry.isDirectory()) {
      chmodSync(path, 0o755);
      continue;
    }
    if (!entry.isFile()) throw Error('Unexpected Debian member type: ' + member);
    const hash = createHash('md5'); // Debian package database checksum format.
    for await (const chunk of createReadStream(path)) hash.update(chunk);
    checksums.push(hash.digest('hex') + '  ' + member);
  }
  return { installedSize: Math.floor(bytes / 1024), md5sums: checksums.join('\n') + '\n' };
}

export async function buildLinuxDeb(app, output, root = appRoot) {
  const arch = architectures[process.arch];
  if (process.platform !== 'linux' || !arch) throw Error('Unsupported host for the native Debian package');
  const sourceDir = join(root, 'app');
  const config = JSON.parse(readFileSync(join(sourceDir, 'product.json')));
  const { productName, bundle } = config;
  const deb = bundle.linux.deb;
  const violations = linuxDebBindingViolations(config);
  if (violations.length) throw Error(violations.join('\n'));
  if (productName !== 'Polaris' || bundle.category !== 'public.app-category.utilities' ||
      bundle.externalBin?.length || bundle.fileAssociations?.length || config.plugins?.['deep-link'] ||
      Object.keys(deb).some(key => !['depends', 'recommends', 'files', 'postInstallScript', 'preRemoveScript'].includes(key))) {
    throw Error('Debian metadata changed beyond the supported Polaris layout');
  }
  if (deb.depends.some(name => /webkit|javascriptcore/i.test(name))) throw Error('Unexpected WebKit dependency in native Debian package');
  const version = readDesktopAppVersion(root);
  const name = `${productName}_${version}_${arch}`;
  const data = join(output, name, 'data');
  const control = join(data, 'DEBIAN');
  const packagePath = join(output, name + '.deb');

  mkdirSync(dirname(output), { recursive: true });
  mkdirSync(output);
  try {
    stageLinuxDesktop(app, data, sourceDir, config);
    copyLinuxDataFiles(data, sourceDir, deb.files);

    const { installedSize, md5sums } = await controlData(data);
    const description = bundle.longDescription.split('\n').map(line => ' ' + (line.trim() || '.'));
    const fields = [`Package: polaris`, `Version: ${version}`, `Architecture: ${arch}`,
      `Installed-Size: ${installedSize}`, `Maintainer: ${bundle.publisher}`, 'Priority: optional',
      `Depends: ${deb.depends.join(', ')}`, `Recommends: ${deb.recommends.join(', ')}`,
      `Description: ${bundle.shortDescription}`, ...description];
    copyLinuxFile(resolve(sourceDir, deb.postInstallScript), join(control, 'postinst'), 0o755);
    copyLinuxFile(resolve(sourceDir, deb.preRemoveScript), join(control, 'prerm'), 0o755);
    for (const [basename, contents] of [['control', fields.join('\n') + '\n'], ['md5sums', md5sums]]) {
      const path = join(control, basename);
      writeFileSync(path, contents, { flag: 'wx' });
      chmodSync(path, 0o644);
    }
    chmodSync(data, 0o755);
    chmodSync(control, 0o755);
    execFileSync('dpkg-deb', ['--root-owner-group', '-Zgzip', '-z6', '--build', data, packagePath], { stdio: 'inherit' });
    renameSync(control, join(dirname(data), 'control'));
    return packagePath;
  } catch (error) {
    rmSync(output, { recursive: true });
    throw error;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv.length !== 4) throw Error('Usage: node scripts/build-linux-deb.mjs APP NEW_BUNDLE_DIR');
  await buildLinuxDeb(resolve(process.argv[2]), resolve(process.argv[3]));
}
