import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { ALL_PACKAGE_PLATFORMS, classifyImpact } from './classify-ci-impact.mjs';
import { verifyBrandSource } from './brand-source.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const source = 'assets/branding/polaris-logo.svg';

test('R01 admits the current source tree and keeps release-impact selection on the exact inputs', () => {
  verifyBrandSource(root);
  for (const path of [source, 'scripts/brand-source.mjs']) {
    assert.deepEqual(classifyImpact([path]), {
      kernel: false, platforms: ALL_PACKAGE_PLATFORMS, preflight: true, hasPackage: true,
      localesOnly: false, android: true, unregisteredScopes: [], paths: [path],
    }, path);
  }
});

test('only desktop checks require the tray image used by Slint', t => {
  const root = mkdtempSync(join(tmpdir(), 'polaris-brand-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const logo = join(root, source);
  const tray = join(root, 'assets/branding/tray/tray-star-filled.svg');
  mkdirSync(dirname(tray), { recursive: true });
  assert.throws(() => verifyBrandSource(root), /polaris-logo/);
  writeFileSync(logo, '');
  assert.throws(() => verifyBrandSource(root), /polaris-logo/);
  writeFileSync(logo, '<svg/>');
  verifyBrandSource(root);
  assert.throws(() => verifyBrandSource(root, { desktop: true }), /tray-star-filled/);
  writeFileSync(tray, '<svg/>');
  verifyBrandSource(root, { desktop: true });
});
