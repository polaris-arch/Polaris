import { execFileSync } from 'node:child_process';
import { chmodSync, cpSync, lstatSync, mkdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { dirname, isAbsolute, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { readDesktopAppVersion } from './lib/desktop-app-version.mjs';
import { copyLinuxDataFiles, copyLinuxFile, stageLinuxDesktop } from './lib/linux-deb-layout.mjs';
import { finalizeAppImage } from './postprocess-appimage.mjs';

const repository = fileURLToPath(new URL('../', import.meta.url));
const arch = 'x86_64';
const gioModules = 'usr/lib/gio/modules';

function executableFile(path) {
  const stat = lstatSync(path);
  if (!stat.isFile() || !(stat.mode & 0o111)) throw Error('Expected a regular executable: ' + path);
  return path;
}

export function buildLinuxAppImage(app, output, tools, {
  root = repository, run = execFileSync, finalize = finalizeAppImage,
} = {}) {
  if (process.platform !== 'linux' || process.arch !== 'x64') throw Error('The Linux AppImage release target is x86_64');
  // linuxdeploy discovers its GTK plugin beside the AppImage, before searching PATH.
  const linuxdeploy = executableFile(join(tools, 'linuxdeploy-x86_64.AppImage'));
  const appRun = executableFile(join(tools, 'AppRun-x86_64'));
  const outputPlugin = executableFile(join(tools, 'linuxdeploy-plugin-appimage.AppImage'));
  executableFile(join(tools, 'linuxdeploy-plugin-gtk.sh'));

  const sourceDir = join(root, 'app');
  const config = JSON.parse(readFileSync(join(sourceDir, 'product.json')));
  const { productName, bundle } = config;
  const image = bundle.linux.appimage;
  if (productName !== 'Polaris' || image.bundleMediaFramework || bundle.externalBin?.length ||
      bundle.fileAssociations?.length || config.plugins?.['deep-link']) {
    throw Error('AppImage inputs changed beyond the supported Polaris layout');
  }
  const version = readDesktopAppVersion(root);
  const appDir = join(output, `${productName}.AppDir`);
  const artifact = join(output, `${productName}_${version}_amd64-linux.AppImage`);

  mkdirSync(dirname(output), { recursive: true });
  mkdirSync(output);
  try {
    const { executable, largestIcon } = stageLinuxDesktop(app, appDir, sourceDir, config);
    const firstApp = readFileSync(executable);
    copyLinuxDataFiles(appDir, sourceDir, image.files);
    if (!largestIcon) throw Error('AppImage requires a square desktop icon');
    const icon = `${productName}.png`;
    copyLinuxFile(largestIcon, join(appDir, icon), 0o644);
    symlinkSync(icon, join(appDir, '.DirIcon'));
    copyLinuxFile(appRun, join(appDir, 'AppRun'), 0o755);

    // Deploy the GIO modules before linuxdeploy scans ELF dependencies. The
    // upstream GTK plugin handles GTK, schemas and pixbuf loaders separately.
    const hostGio = run('pkg-config', ['--variable=giomoduledir', 'gio-2.0'], { encoding: 'utf8' }).trim();
    if (!isAbsolute(hostGio)) throw Error('pkg-config did not return an absolute GIO module directory');
    const bundledGio = join(appDir, gioModules);
    cpSync(hostGio, bundledGio, { recursive: true, verbatimSymlinks: true });
    run('gio-querymodules', [bundledGio], { stdio: 'inherit' });

    run(linuxdeploy, ['--appimage-extract-and-run', '--appdir', appDir, '--plugin', 'gtk'], {
      env: { ...process.env, APPIMAGE_EXTRACT_AND_RUN: '1', ARCH: arch, DEPLOY_GTK_VERSION: '3' },
      stdio: 'inherit',
    });
    executableFile(join(appDir, 'AppRun'));
    const wrapped = executableFile(join(appDir, 'AppRun.wrapped'));
    if (!readFileSync(wrapped).equals(readFileSync(appRun))) throw Error('linuxdeploy replaced the bundled AppRun');
    const gtkHook = join(appDir, 'apprun-hooks', 'linuxdeploy-plugin-gtk.sh');
    // Preserve native Wayland and keep incompatible host GIO modules away from bundled GLib.
    const hook = readFileSync(gtkHook, 'utf8').replace(/^export GDK_BACKEND=x11(?:[ \t]+#.*)?\r?\n/m, '');
    writeFileSync(gtkHook, `${hook}\nexport GIO_MODULE_DIR="$APPDIR/${gioModules}"\n`);
    // linuxdeploy can rewrite the staged executable. AppRun supplies the bundled
    // library path, so keep the first Cargo App verbatim for the final readback.
    if (!readFileSync(executableFile(executable)).equals(firstApp)) writeFileSync(executable, firstApp);
    chmodSync(executable, 0o755);
    finalize({ appDir, artifact, tool: outputPlugin, arch }, root);
    return artifact;
  } catch (error) {
    rmSync(output, { recursive: true, force: true });
    throw error;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv.length !== 5) throw Error('Usage: node scripts/build-linux-appimage.mjs APP NEW_BUNDLE_DIR TOOL_DIR');
  buildLinuxAppImage(...process.argv.slice(2).map(path => resolve(path)));
}
