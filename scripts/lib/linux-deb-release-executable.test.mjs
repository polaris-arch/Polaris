import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { assertDebProductExecutable } from './formal-package-selection.mjs';

const app = 'usr/bin/polaris';
const row = { kind: 'file', mode: 0o755, bytes: 12 };

test('Debian publication uses the exact non-aliased executable required by the native removal hook', () => {
  const hook = readFileSync(new URL('../../packaging/linux/deb/prerm', import.meta.url), 'utf8');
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

test('Debian migration does not ask an installed process to quit on upgrade or alternate root', () => {
  const hook = readFileSync(new URL('../../packaging/linux/deb/prerm', import.meta.url), 'utf8');
  const code = hook.split(/\r?\n/).map((line) => line.trim())
    .filter((line) => line && !line.startsWith('#'));
  // Evaluate only the actual first guard as data. No maintainer hook, system
  // executable, signal, socket or shell command is invoked by this test.
  const condition = code[0].match(/^if (.*); then$/);
  assert.ok(condition, 'a no-op guard must be the first executable statement');
  assert.deepEqual(code.slice(1, 3), ['exit 0', 'fi']);
  const clauses = condition[1].split(' || ');
  const known = new Map([
    ['[ "$#" -ne 1 ]', (args) => args.length !== 1],
    ['[ "$1" != remove ]', (args) => args[0] !== 'remove'],
    ['[ -n "${DPKG_ROOT:-}" ]', (_args, root) => root.length > 0],
  ]);
  assert.deepEqual(clauses, [...known.keys()]);
  for (const [args, dpkgRoot, expected] of [
    [['remove'], '', false],
    [['upgrade', '1.2.3'], '', true],
    [['deconfigure'], '', true],
    [['remove'], '/synthetic/alternate-root', true],
    [['remove', 'extra'], '', true],
    [[], '', true],
  ]) {
    assert.equal(clauses.some((clause) => known.get(clause)(args, dpkgRoot)), expected);
  }
});
