import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const workflow = readFileSync(join(root, '.github/workflows/package.yml'), 'utf8');
function workflowStep(name, source = workflow) {
  const start = source.indexOf('      - name: ' + name + '\n');
  assert.ok(start >= 0, name);
  return source.slice(start).split(/\r?\n      - name: /, 1)[0];
}

function workflowShell(name, source = workflow) {
  const script = workflowStep(name, source).split('        run: |\n')[1];
  assert.ok(script, name);
  const lines = script.split('\n');
  const end = lines.findIndex(line => line && !line.startsWith('          '));
  return lines.slice(0, end < 0 ? lines.length : end).map(line => line.slice(10)).join('\n');
}
const testShell = (name, fn) => test(name, { skip: process.platform === 'win32' }, fn);

testShell('formal desktop workflow compiles each App once and preserves first bytes and canonical artifacts', () => {
  const work = mkdtempSync(join(realpathSync(tmpdir()), 'polaris-workflow-'));
  try {
    const commands = join(work, 'tools');
    mkdirSync(commands);
    writeFileSync(join(commands, 'cargo'), String.raw`#!/usr/bin/env node
const fs = require('node:fs'), p = require('node:path');
const args = process.argv.slice(2);
fs.appendFileSync(process.env.CALLS, JSON.stringify({ tool: 'cargo', args, macFloor: process.env.MACOSX_DEPLOYMENT_TARGET }) + '\n');
const target = args.includes('--target') ? args[args.indexOf('--target') + 1] : '';
const release = p.join('target', target, 'release');
fs.mkdirSync(release, { recursive: true });
fs.writeFileSync(p.join(release, 'polaris'), 'first Cargo product');
console.log('original compiler output');
`, { mode: 0o700 });
    const producer = String.raw`import fs from 'node:fs';
import p from 'node:path';
const [app, output, platform] = process.argv.slice(2);
const script = p.basename(process.argv[1]);
if (p.dirname(p.dirname(output)) !== p.dirname(app) ||
    !p.basename(p.dirname(app)).startsWith('polaris-native-bundle-')) throw Error('unbound fixture output');
if (fs.readFileSync(app, 'utf8') !== 'first Cargo product') throw Error('incorrect input');
fs.appendFileSync(process.env.CALLS, JSON.stringify({ script, platform, output: p.basename(output) }) + '\n');
fs.mkdirSync(output, { recursive: true });
fs.writeFileSync(p.join(output, 'owned'), 'packager output');
console.log('original bundler output');
if (process.env.FIXTURE_CHANGE_COPY === '1' && !script.endsWith('deb.mjs')) fs.writeFileSync(app, 'changed input');
process.exitCode = Number(process.env.FIXTURE_RESULT);
`;
    const legs = [
      ['Linux', 'linux', 'x86_64-unknown-linux-gnu', 'appimage'],
      ['macOS', 'mac-arm64', 'aarch64-apple-darwin', 'macos'],
      ['macOS', 'mac-x64', 'x86_64-apple-darwin', 'macos'],
    ];
    for (const [os, label, target, kind] of legs) {
      for (const result of ['success', 'changed', 'failed']) {
        const cwd = join(work, label + ' ' + result);
        mkdirSync(join(cwd, 'scripts'), { recursive: true });
        for (const script of ['build-macos-app', 'build-linux-deb', 'build-linux-appimage']) {
          writeFileSync(join(cwd, 'scripts', script + '.mjs'), producer);
        }
        const conf = join(cwd, 'app/product.json');
        mkdirSync(join(cwd, 'app'));
        // A different fixture floor catches a hard-coded value in the workflow.
        writeFileSync(conf, JSON.stringify({ bundle: { macOS: { minimumSystemVersion: '13.7' } } }));
        const mac = os === 'macOS', cargoTarget = mac ? ['--target', target] : [];
        const release = join(cwd, 'target', mac ? target : '', 'release');
        const app = join(release, 'polaris'), canonical = join(release, 'bundle', kind, 'owned');
        const calls = join(cwd, 'calls'), buildLog = join(cwd, 'cargo.log'), bundleLog = join(cwd, 'bundle.log');
        const env = { ...process.env, PATH: commands + ':' + process.env.PATH,
          CALLS: calls, RUNNER_OS: os, RUST_TARGET: target, CORE_DIR: label, POLARIS_APPIMAGE_TOOLS: 'inert-tools',
          POLARIS_CARGO_LOG: buildLog, POLARIS_BUNDLE_LOG: bundleLog,
          FIXTURE_CHANGE_COPY: result === 'changed' ? '1' : '0', FIXTURE_RESULT: result === 'failed' ? '37' : '0' };
        delete env.MACOSX_DEPLOYMENT_TARGET;
        const run = name => spawnSync('bash', ['--noprofile', '--norc', '-e', '-o', 'pipefail', '-c', workflowShell(name)],
          { cwd, env, encoding: 'utf8', timeout: 5000 });
        const build = run('Compile native desktop App');
        assert.ifError(build.error);
        assert.equal(build.status, 0, build.stderr);
        assert.match(readFileSync(buildLog, 'utf8'), /original compiler output/);
        mkdirSync(join(release, 'bundle', kind), { recursive: true });
        writeFileSync(canonical, 'old canonical output');
        const pack = run('Bundle native desktop App');
        assert.ifError(pack.error);
        assert.equal(pack.status, result === 'success' ? 0 : result === 'changed' ? 1 : 37, pack.stderr + pack.stdout);
        assert.match(readFileSync(bundleLog, 'utf8'), /original bundler output/);
        const [built, ...actions] = readFileSync(calls, 'utf8').trim().split('\n').map(JSON.parse);
        const linux = [{ script: 'build-linux-deb.mjs', output: 'deb' }];
        if (result !== 'failed') linux.push({ script: 'build-linux-appimage.mjs', output: 'appimage', platform: 'inert-tools' });
        assert.deepEqual(actions, mac ? [{ script: 'build-macos-app.mjs', output: 'macos', platform: label }] : linux);
        assert.deepEqual(built, { tool: 'cargo', args: ['build', '--locked', '--release', '--target-dir', 'target',
          '-p', 'polaris', '--bin', 'polaris', ...cargoTarget], ...(mac && { macFloor: '13.7' }) });
        assert.equal(readFileSync(app, 'utf8'), 'first Cargo product');
        assert.equal(readFileSync(canonical, 'utf8'), result === 'success' ? 'packager output' : 'old canonical output');
        assert.deepEqual(readdirSync(release).filter(name => name.startsWith('polaris-native-bundle-')), []);
      }
    }
  } finally { rmSync(work, { recursive: true, force: true }); }
});

test('formal workflow retains Windows custody and prepares each Linux carrier before asset verification', () => {
  assert.match(workflowStep('Freeze Windows package inputs and isolate outputs'), /windows-package-integrity\.mjs prepare/);
  assert.match(workflowStep('Build Windows installers with first Cargo evidence'), /windows-package-integrity\.mjs produce/);
  assert.match(workflowStep('Verify final Windows installer and portable archive'), /windows-package-integrity\.mjs assemble/);
  const bundler = workflowStep('Bundle native desktop App');
  const verify = workflowStep('Verify Linux update-asset naming and size contract');
  assert.ok(workflow.indexOf(bundler) < workflow.indexOf(verify));
  assert.match(workflowStep('Preserve native desktop build logs'), /polaris-bundle-/);
});

testShell('desktop package selection rejects a malformed or different candidate before resolving the matrix', () => {
  const script = workflowShell('Resolve platform matrix');
  const matrix = script.indexOf('\nall=');
  assert.ok(matrix > 0);
  const sha = 'a'.repeat(40);
  for (const core of [sha, 'not-a-sha', 'b'.repeat(40)]) {
    const result = spawnSync('bash', ['-c', script.slice(0, matrix)], {
      env: { EXPECTED_CANDIDATE: sha, CORE_CANDIDATE: core, SYSTEM_CANDIDATE: '' },
      encoding: 'utf8',
    });
    assert.ifError(result.error);
    assert.equal(result.status, core === sha ? 0 : 1, result.stderr);
  }
});

testShell('Windows SYSTEM checks require a full manual package for the exact main commit', () => {
  const script = workflowShell('Resolve platform matrix');
  const matrix = script.indexOf('\nall=');
  assert.ok(matrix > 0);
  const sha = 'a'.repeat(40);
  const env = {
    EXPECTED_CANDIDATE: sha, CORE_CANDIDATE: sha, SYSTEM_CANDIDATE: sha, GITHUB_SHA: sha,
    GITHUB_EVENT_NAME: 'workflow_dispatch', GITHUB_REPOSITORY: 'polaris-arch/Polaris',
    GITHUB_REF: 'refs/heads/polaris-main', PLATFORM: 'all', PLATFORMS_JSON: '', LIGHT_BUILD: 'false',
  };
  for (const change of [{}, { LIGHT_BUILD: 'true' }, { PLATFORM: 'windows' },
    { GITHUB_EVENT_NAME: 'push' }, { SYSTEM_CANDIDATE: 'b'.repeat(40) }]) {
    const result = spawnSync('bash', ['-c', script.slice(0, matrix)], { env: { ...env, ...change }, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, Object.keys(change).length ? 1 : 0, result.stderr);
  }
});

testShell('release risk rejects failed or skipped selected legs', () => {
  const risk = readFileSync(join(root, '.github/workflows/release-risk.yml'), 'utf8');
  const script = workflowShell('Require every selected release-risk leg', risk);
  const legs = ['PREFLIGHT', 'PACKAGE', 'ANDROID'];
  const passed = { CLASSIFY_RESULT: 'success' };
  for (const leg of legs) {
    passed[leg + '_REQUIRED'] = 'true';
    passed[leg + '_RESULT'] = 'success';
  }
  const run = (changes, status) => {
    const result = spawnSync('bash', ['-c', script], { env: { ...passed, ...changes }, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, status, result.stdout + result.stderr);
  };
  run({}, 0);
  run({ CLASSIFY_RESULT: 'failure' }, 1);
  for (const leg of legs) {
    run({ [leg + '_RESULT']: 'skipped' }, 1);
    run({ [leg + '_RESULT']: 'failure' }, 1);
    run({ [leg + '_REQUIRED']: 'false', [leg + '_RESULT']: 'skipped' }, 0);
  }
});
