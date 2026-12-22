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

test('formal Debian provider implements the installed no-environment removal command before choosing a host', () => {
  const source = (path) => readFileSync(new URL('../../' + path, import.meta.url), 'utf8');
  const hook = source('packaging/linux/deb/prerm');
  const runtime = source('src-tauri/src/deb_removal.rs');
  const argument = /^pub\(crate\) const CHECK_ARG: &str = "([^"]+)";$/m.exec(runtime)?.[1];
  const installed = /^const INSTALLED_EXE: &str = "([^"]+)";$/m.exec(runtime)?.[1];
  assert.equal(installed, '/' + app);
  assert.ok(argument, 'the real Debian runner must own a CLI argument');
  const hookLine = hook.split(/\r?\n/).find((line) => line.includes('/usr/bin/env -i'));
  assert.ok(hookLine?.trim().endsWith('/usr/bin/env -i ' + installed + ' ' + argument + '; then'),
    'prerm must pass the exact installed path and one argument in an empty environment');

  const packageName = (manifest) => /^\[package\]\s*\nname\s*=\s*"([^"]+)"/m.exec(manifest)?.[1];
  const compactCode = (code) => code.split(/\r?\n/)
    .filter((line) => !line.trimStart().startsWith('//')).join('').replace(/\s+/g, '');
  const checkProvider = (binary, entry, shell) => {
    assert.equal('/usr/bin/' + binary, installed);
    assert.ok(compactCode(entry).includes('fnmain(){polaris_lib::run();}'),
      'the installed Cargo entry must call the product preflight');
    const code = compactCode(shell);
    const start = code.indexOf('pubfnrun(){');
    const guard = code.indexOf('ifargs.get(1).is_some_and(|arg|arg==deb_removal::CHECK_ARG){', start);
    const exit = code.indexOf('std::process::exit(i32::from(args.len()!=2||deb_removal::prepare().is_err(),));', guard);
    const display = code.indexOf('lethas_display=', exit);
    const startup = code.indexOf('matchresolve_startup(&args,has_display)', display);
    const provider = code.indexOf('run_legacy_host(arg_hidden);', startup);
    assert.ok(start >= 0 && start < guard && guard < exit && exit < display && display < startup && startup < provider,
      'removal must exit before display checks, runtime/provider construction or the single-instance host');
  };
  const productManifest = source('src-tauri/Cargo.toml');
  const productEntrypoint = source('src-tauri/src/main.rs');
  const productRun = source('src-tauri/src/lib.rs');
  assert.equal(packageName(productManifest), 'polaris');
  assert.doesNotMatch(productManifest, /^autobins\s*=\s*false$/m);
  checkProvider(packageName(productManifest), productEntrypoint, productRun);

  // Correct archive path alone would accept this synthetic copy. Renaming the
  // current Slint staging binary cannot grant its entry point the product CLI.
  const stage = 'experiments/slint-skia/native-app/';
  assert.equal(packageName(source(stage + 'Cargo.toml')), 'polaris-slint-native-app');
  assert.doesNotThrow(() => assertDebProductExecutable(new Map([[app, row]])));
  assert.throws(() => checkProvider('polaris', source(stage + 'src/main.rs'), productRun),
    /installed Cargo entry must call the product preflight/);
  assert.throws(() => checkProvider('polaris', productEntrypoint,
    productRun.replace('deb_removal::prepare().is_err()', 'false')), /removal must exit before/);
});
