import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { ALL_PACKAGE_PLATFORMS, classifyImpact } from './classify-ci-impact.mjs';
import { verifyRetiredBrandSource } from './retired-brand-source.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const source = 'assets/branding/polaris-logo.svg';
const oldTauri = 'src-tauri/icons/polaris-logo.svg';
const oldWeb = 'ui/public/polaris-logo.svg';

test('R01 admits the current source tree and keeps release-impact selection on the exact inputs', () => {
  verifyRetiredBrandSource(root);
  for (const path of [source, oldTauri, oldWeb, 'scripts/retired-brand-source.mjs']) {
    assert.deepEqual(classifyImpact([path]), {
      kernel: false, platforms: ALL_PACKAGE_PLATFORMS, preflight: true, hasPackage: true,
      localesOnly: false, android: true, unregisteredScopes: [], paths: [path],
    }, path);
  }
});

test('real producer entrypoints reject retired authored artwork before launching any external tools', () => {
  const fixture = `
    import fs from 'node:fs';
    import cp from 'node:child_process';
    import { syncBuiltinESMExports } from 'node:module';
    import { resolve } from 'node:path';
    const path = resolve(process.env.R01_FIXTURE);
    const original = fs.lstatSync;
    fs.lstatSync = (found, options) => {
      if (found !== path) return original(found, options);
      switch (process.env.R01_TYPE) {
        case 'file': return { isFile: () => true, size: 1 };
        case 'empty': return { isFile: () => true, size: 0 };
        case 'directory': return { isFile: () => false };
        case 'dangling': return { isFile: () => false, isSymbolicLink: () => true };
        case 'missing': return undefined;
      }
      throw Error('unexpected fixture');
    };
    for (const name of ['exec', 'execFile', 'execFileSync', 'execSync', 'spawn', 'spawnSync', 'fork']) {
      cp[name] = () => { throw Error('external tool launch forbidden by source fixture'); };
    }
    syncBuiltinESMExports();
  `;
  const prelude = 'data:text/javascript;base64,' + Buffer.from(fixture).toString('base64');
  const commands = [
    ['scripts/verify-packaging.mjs', 'confs'],
    ['scripts/build-android-apk.mjs', '--apk', '--config', 'unused-explicit-override.json'],
    ['scripts/mobile-core/build-apple-app.mjs', ...['source', 'go', 'gomobile', 'gobind', 'work', 'cache'].flatMap(key => ['--' + key, 'unused'])],
  ];
  if (process.platform === 'linux' || process.platform === 'darwin') {
    commands.push(['scripts/local-package.mjs', process.platform === 'linux' ? '--platform=linux' : '--platform=mac-arm64']);
  }
  for (const cmd of commands) {
    const mutations = [
      [oldTauri, 'file', 'Retired R01 brand source must not exist: ' + oldTauri],
      [oldWeb, 'directory', 'Retired R01 brand source must not exist: ' + oldWeb],
      [oldWeb, 'dangling', 'Retired R01 brand source must not exist: ' + oldWeb],
      [source, 'missing', 'R01 requires the nonempty shared brand source: ' + source],
      [source, 'empty', 'R01 requires the nonempty shared brand source: ' + source],
      [source, 'dangling', 'R01 requires the nonempty shared brand source: ' + source],
    ];
    for (const kind of ['connecting', 'error', 'filled', 'outline']) {
      const retired = `src-tauri/icons/tray-star-${kind}.svg`;
      const master = `assets/branding/tray/tray-star-${kind}.svg`;
      mutations.push(
        [retired, 'file', 'Retired tray artwork source must not exist: ' + retired],
        [retired, 'dangling', 'Retired tray artwork source must not exist: ' + retired],
        [master, 'missing', 'Tray artwork requires the nonempty shared master: ' + master],
        [master, 'empty', 'Tray artwork requires the nonempty shared master: ' + master],
        [master, 'dangling', 'Tray artwork requires the nonempty shared master: ' + master],
      );
    }
    for (const [path, type, expected] of mutations) {
      const out = spawnSync(process.execPath, ['--import', prelude, ...cmd], {
        cwd: root, encoding: 'utf8', timeout: 10000,
        env: { ...process.env, R01_FIXTURE: path, R01_TYPE: type },
      });
      const scope = cmd[0] + ': ' + type + ' ' + path;
      assert.equal(out.error, undefined, scope);
      assert.equal(out.status, 1, scope + '\n' + out.stderr);
      assert.ok(out.stderr.includes(expected), scope + '\n' + out.stderr);
      assert.doesNotMatch(out.stderr, /external tool launch forbidden/u, scope);
    }
  }
});
