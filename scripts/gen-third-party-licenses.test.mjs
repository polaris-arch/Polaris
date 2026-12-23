import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { collectJsInstances, licenseTexts, render } from './gen-third-party-licenses.mjs';
test('both versions and the second instance unique child are collected', () => {
  const values = collectJsInstances({ dependencies: {
    api: { version: '2.11.1', path: '/api-old' },
    plugin: { version: '1', dependencies: { api: { version: '2.12.0', path: '/api-new',
      dependencies: { unique: { version: '7' } } } } },
  } });
  assert.deepEqual(values.filter(p => p.name === 'api').map(p => p.value.version).sort(), ['2.11.1', '2.12.0']);
  assert.ok(values.some(p => p.name === 'unique'));
});
test('repeated instance still traverses expanded occurrences and deduplicates identity', () => {
  const values = collectJsInstances([{ dependencies: { api: { version: '1', path: '/api' } } },
    { dependencies: { api: { version: '1', path: '/api', dependencies: { child: { version: '2' } } } } }]);
  assert.equal(values.filter(p => p.name === 'api').length, 1);
  assert.ok(values.some(p => p.name === 'child'));
});
test('same version peer instances retain their distinct child closures', () => {
  const values = collectJsInstances([{ dependencies: { api: { version: '1', path: '/peer-a' } } },
    { dependencies: { api: { version: '1', path: '/peer-b', dependencies: { child: { version: '2' } } } } }]);
  assert.equal(values.filter(p => p.name === 'api').length, 2);
  assert.ok(values.some(p => p.name === 'child'));
});
test('identical license bodies remain one group containing both versions', () => {
  const text = render(['2.11.1', '2.12.0'].map(version => ({ ecosystem: 'npm', name: 'api', version,
    license: 'MIT', repository: '', texts: [{ name: 'LICENSE', text: 'fixture license body' }] })));
  assert.equal(text.split('fixture license body').length - 1, 1);
  assert.ok(text.includes('api 2.11.1') && text.includes('api 2.12.0'));
});


function scratch(t) {
  const root = mkdtempSync(join(realpathSync(tmpdir()), 'polaris-license-audit-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

test('legacy license generation still reads only its original top-level names', (t) => {
  const root = scratch(t);
  writeFileSync(join(root, 'LICENSE'), '  fixture text  \r\n');
  writeFileSync(join(root, 'NO-READ.txt'), 'outside the original name rule');
  mkdirSync(join(root, 'LICENSES'));
  writeFileSync(join(root, 'LICENSES', 'Apache-2.0.txt'), 'not part of legacy output');
  assert.deepEqual(licenseTexts(root), [{ name: 'LICENSE', text: 'fixture text' }]);
});

test('explicit REUSE audit reads direct candidates in stable order, deduplicating normalized bodies', (t) => {
  const root = scratch(t);
  const reuse = join(root, 'LICENSES');
  mkdirSync(join(reuse, 'unknown'), { recursive: true });
  writeFileSync(join(reuse, 'unknown', 'MIT.txt'), 'not a direct child');
  writeFileSync(join(reuse, 'not-a-text.json'), 'not a candidate text');
  writeFileSync(join(reuse, 'LicenseRef-Local.md'), 'third candidate');
  writeFileSync(join(reuse, 'GPL-3.0-only.txt'), 'second candidate');
  writeFileSync(join(reuse, 'Apache-2.0.txt'), 'first candidate');
  writeFileSync(join(root, 'NOTICE'), 'first candidate  \r\n');
  assert.deepEqual(licenseTexts(root, { reuseAudit: true }), [
    { name: 'NOTICE', text: 'first candidate' },
    { name: 'LICENSES/GPL-3.0-only.txt', text: 'second candidate' },
    { name: 'LICENSES/LicenseRef-Local.md', text: 'third candidate' },
  ]);
  assert.deepEqual(licenseTexts(join(root, 'not-present'), { reuseAudit: true }), []);
});

test('explicit REUSE audit does not follow linked packages, directories, or files', { skip: process.platform === 'win32' }, (t) => {
  const root = scratch(t);
  const pkg = join(root, 'package');
  const outside = join(root, 'outside');
  mkdirSync(pkg);
  mkdirSync(outside);
  writeFileSync(join(outside, 'MIT.txt'), 'must never be read through a link');
  symlinkSync(join(outside, 'MIT.txt'), join(pkg, 'LICENSE'));
  symlinkSync(outside, join(pkg, 'LICENSES'), 'dir');
  symlinkSync(pkg, join(root, 'linked-package'), 'dir');
  const audit = (dir) => licenseTexts(dir, { reuseAudit: true });
  assert.deepEqual(audit(pkg), []);
  assert.deepEqual(audit(join(root, 'linked-package')), []);

  rmSync(join(pkg, 'LICENSES'));
  mkdirSync(join(pkg, 'LICENSES'));
  symlinkSync(join(outside, 'MIT.txt'), join(pkg, 'LICENSES', 'MIT.txt'));
  writeFileSync(join(pkg, 'LICENSES', 'Apache-2.0.txt'), 'a direct local candidate');
  assert.deepEqual(audit(pkg), [{ name: 'LICENSES/Apache-2.0.txt', text: 'a direct local candidate' }]);
});

test('audit CLI does not invoke dependency tools or change the published-license output', (t) => {
  const root = scratch(t);
  mkdirSync(join(root, 'scripts'));
  mkdirSync(join(root, 'pkg', 'LICENSES'), { recursive: true });
  const script = join(root, 'scripts', 'gen-third-party-licenses.mjs');
  copyFileSync(new URL('./gen-third-party-licenses.mjs', import.meta.url), script);
  const out = join(root, 'THIRD-PARTY-LICENSES.md');
  writeFileSync(out, 'unchanged fixture');
  writeFileSync(join(root, 'pkg', 'LICENSES', 'MIT.txt'), 'only a candidate, not a selection');
  const call = (args) => spawnSync(process.execPath, [script, ...args], {
    encoding: 'utf8', env: { ...process.env, PATH: '' },
  });
  const pkg = join(root, 'pkg');
  const result = call(['--audit-reuse', pkg]);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(JSON.parse(result.stdout), [
    { name: 'LICENSES/MIT.txt', text: 'only a candidate, not a selection' },
  ]);
  const mixed = call(['--audit-reuse', pkg, '--check']);
  assert.equal(mixed.status, 1);
  assert.equal(mixed.stdout, '');
  assert.equal(readFileSync(out, 'utf8'), 'unchanged fixture');
});
