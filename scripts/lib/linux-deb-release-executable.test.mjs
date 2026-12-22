import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { assertDebProductExecutable } from './formal-package-selection.mjs';

const app = 'usr/bin/polaris';
const row = { kind: 'file', mode: 0o755, bytes: 12 };

test('Debian publication uses the exact non-aliased executable required by the native removal hook', () => {
  const hook = readFileSync(new URL('../../src-tauri/linux/polaris-prerm', import.meta.url), 'utf8');
  assert.ok(hook.includes('if [ -f /' + app + ' ] && [ -x /' + app + ' ] && [ ! -L /' + app + ' ]; then'));
  assert.ok(hook.includes('/usr/bin/env -i /' + app + ' --prepare-deb-removal'));
  assert.doesNotThrow(() => assertDebProductExecutable(new Map([[app, row]])));
  for (const wrongPath of ['opt/polaris/polaris', 'usr/bin/Polaris', 'usr/local/bin/polaris']) {
    assert.throws(() => assertDebProductExecutable(new Map([[wrongPath, row]])), /formal DEB missing \/usr\/bin\/polaris/);
  }
  for (const target of ['Polaris', 'usr/bin/Polaris']) {
    assert.throws(() => assertDebProductExecutable(new Map([[app, { ...row, kind: 'link', target }]])),
      /must not be an archive link/);
  }
  for (const mutant of [{ mode: 0o644 }, { bytes: 0 }]) {
    assert.throws(() => assertDebProductExecutable(new Map([[app, { ...row, ...mutant }]])),
      /must be non-empty and executable/);
  }
});
