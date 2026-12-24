import assert from 'node:assert/strict';
import { appendFileSync, chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statfsSync, statSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import { test } from 'node:test';
import { macOpenGuideViolations } from './lib/macos-open-guide.mjs';
const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const names = ['packaging/macos-dmg-open-guide.txt', 'README.md', 'README.en.md', 'README.zh-TW.md', 'README.ru.md', 'README.fa.md'];
const guide = read(names[0]);
const texts = Object.fromEntries(names.map((name) => [name, read(name)]));
test('bypass command cannot appear in the guide or any README', () => {
  assert.deepEqual(macOpenGuideViolations(texts), []);
  for (const command of ['xattr -cr /Applications/Polaris.app', 'spctl --master-disable']) {
    for (const name of names) assert.ok(macOpenGuideViolations({ ...texts, [name]: `${texts[name]}\n${command}` }).some((e) => e.includes('security-bypass')));
  }
});

const workflow = read('.github/workflows/package.yml');
const guideSteps = ['Embed macOS first-open guide and seal app bundle', 'Verify guide is actually inside the dmg'];
function guideStep(name) {
  const step = workflow.split(`      - name: ${name}\n`)[1]?.split('\n      - name: ')[0];
  assert.ok(step, `missing workflow step: ${name}`);
  return step.split('        run: |\n')[1].split('\n').filter((line) => line.startsWith('          ') || line === '')
    .map((line) => line.slice(10)).join('\n')
    .replaceAll('${{ matrix.rust_target }}', 'fixture-target').replaceAll('${{ matrix.core_dir }}', 'mac-arm64');
}

function assertOwnedGuideScript(name, script) {
  assert.ok(script);
  const create = script.indexOf('set targetWindow to make new Finder window to targetFolder');
  const id = script.indexOf('set targetWindowID to (get id of targetWindow)', create);
  const target = script.indexOf('if ((get target of targetWindow) as alias) is not targetFolder then error', id);
  const closeable = script.indexOf('if not (get closeable of targetWindow) then error', target);
  const firstUse = script.indexOf(name === guideSteps[0] ? 'set current view of targetWindow' : 'set guidePosition to position of item guideName of targetFolder');
  const readback = script.indexOf('set guidePosition to position of item guideName of targetFolder', closeable);
  const recheck = script.indexOf('if ((get target of closingWindow) as alias) is not targetFolder then error', readback);
  const closingCloseable = script.indexOf('if not (get closeable of closingWindow) then error', recheck);
  const close = script.indexOf('close Finder window id targetWindowID', recheck);
  assert.ok(create >= 0 && id > create && target > id && closeable > target && firstUse > closeable && readback >= firstUse && recheck > readback && close > recheck);
  assert.ok(script.includes('if not (exists targetWindow) then error'));
  assert.ok(script.includes('if not (exists closingWindow) then error'));
  assert.ok(closingCloseable >= 0 && closingCloseable > recheck && closingCloseable < close,
    'closing closeable proof must exist after target recheck and before the owned close');
  assert.doesNotMatch(script, /open targetFolder|container window|front window|close (?:every|all|targetWindow|closingWindow)/);
}
test('both Finder scripts create their own viewer and validate the same ID/target before use and close', () => {
  for (const name of guideSteps) {
    const script = guideStep(name).split("<<'APPLESCRIPT'\n")[1]?.split('\nAPPLESCRIPT')[0];
    assertOwnedGuideScript(name, script);
    const lines = script.split('\n');
    const proof = lines.find(line => line.includes('if not (get closeable of closingWindow) then error'));
    const recheck = lines.find(line => line.includes('if ((get target of closingWindow) as alias) is not targetFolder then error'));
    const close = lines.find(line => line.includes('close Finder window id targetWindowID'));
    for (const line of [proof, recheck, close]) assert.equal(script.split(line).length - 1, 1);
  }
});

// Execute the actual two workflow shell bodies with command stubs. No AppleScript,
// Finder, hdiutil or codesign process runs: all native commands below are functions.
const posix = process.platform !== 'win32';
const stubCommands = String.raw`
staged_source=''
hdiutil() {
  case "$1" in
    create)
      [ "$2" = -srcfolder ] || return 26
      staged_source="$3"
      [ -x "$staged_source/Polaris.app/Contents/MacOS/polaris" ] || return 26
      [ -L "$staged_source/Applications" ] && [ "$(readlink "$staged_source/Applications")" = /Applications ] || return 26
      cmp -s packaging/macos-dmg-open-guide.txt "$staged_source/README First.txt" || return 26
      printf 'create:UDRW\n' >> "$STUB_LOG"
      while [ "$1" != -o ]; do shift; done
      shift; : > "$1" ;;
    convert)
      printf 'convert:%s\n' "$4" >> "$STUB_LOG"
      while [ "$#" -gt 0 ]; do
        if [ "$1" = -o ]; then shift; : > "$1"; break; fi
        shift
      done ;;
    resize) printf 'resize:%s\n' "$3" >> "$STUB_LOG" ;;
    attach)
      [ "$STUB_ATTACH_FAIL" = 0 ] || return 21
      while [ "$1" != -mountpoint ]; do shift; done
      shift
      printf 'attach:%s\n' "$1" >> "$STUB_LOG"
      if [ -n "$staged_source" ]; then
        cp -Rp "$staged_source/." "$1/"
      else
        cp -Rp "$FIXTURE_APP" "$1/Polaris.app"
        ln -s "$STUB_APPLICATIONS_TARGET" "$1/Applications"
        cp packaging/macos-dmg-open-guide.txt "$1/README First.txt"
      fi
      [ "$STUB_BAD_GUIDE" = 0 ] || printf corrupted > "$1/README First.txt" ;;
    detach)
      printf 'detach:%s\n' "$2" >> "$STUB_LOG"
      if [ "$STUB_DETACH_FAIL" != 0 ] || { [ "$STUB_DETACH_FAIL_ONCE" = 1 ] && [ "$(grep -c '^detach:' "$STUB_LOG")" = 1 ]; }; then
        echo 'hdiutil stub: detach failed (22)' >&2
        return 22
      fi
      rm -rf "$2/Polaris.app" "$2/Applications" "$2/README First.txt" ;;
    *) return 23 ;;
  esac
}
ditto() { cp -Rp "$1" "$2"; }
lipo() {
  [ "$1" = -archs ] && [ -f "$2" ] || return 27
  printf '%s\n' "$STUB_ARCH"
}
osascript() {
  cat > "$STUB_APPLESCRIPT"
  printf 'osascript:%s\n' "$2" >> "$STUB_LOG"
  count=$(sed -n '/^osascript:/p' "$STUB_LOG" | wc -l | tr -d ' ')
  if [ "$STUB_SCRIPT_FAIL_ON" = "$count" ]; then
    echo 'Finder stub: close event failed (-1708)' >&2
    return 24
  fi
  printf '%s\n' "$STUB_LAYOUT"
}
codesign() {
  printf 'codesign:%s\n' "$*" >> "$STUB_LOG"
  [ "$STUB_CODESIGN_FAIL" = 0 ]
}
stat() {
  [ "$1" = -f ] && [ "$2" = %z ] || return 25
  printf '%s\n' "$STUB_IMAGE_BYTES"
}
sleep() { :; }
`;

function runGuideStep(name, options = {}) {
  const root = mkdtempSync(join(tmpdir(), "polaris guide 'owned' $x-"));
  try {
    const bundle = join(root, 'target/fixture-target/release/bundle/dmg');
    mkdirSync(bundle, { recursive: true });
    const app = join(bundle, '../macos/Polaris.app');
    mkdirSync(join(app, 'Contents/MacOS'), { recursive: true });
    writeFileSync(join(app, 'Contents/MacOS/polaris'), 'first Cargo App', { mode: 0o755 });
    const images = options.images ?? (name === guideSteps[0] ? 0 : 1);
    for (let n = 0; n < images; n++) writeFileSync(join(bundle, `${n}.dmg`), 'fixture');
    mkdirSync(join(root, 'app'));
    writeFileSync(join(root, 'app/product.json'), read('app/product.json'));
    mkdirSync(join(root, 'packaging'));
    writeFileSync(join(root, 'packaging/macos-dmg-open-guide.txt'), guide);
    mkdirSync(join(root, 'scripts'));
    writeFileSync(join(root, 'scripts/macos-nested-code.mjs'), "import { appendFileSync, statSync } from 'node:fs';\n"
      + "const [app, ref] = process.argv.slice(2);\n"
      + "if (process.argv.length !== 4 || !statSync(app, { throwIfNoEntry: false })?.isDirectory()) process.exit(1);\n"
      + "appendFileSync(process.env.STUB_LOG, `nested:${ref}\\n`);\n"
      + "process.exitCode = (process.env.STUB_NESTED_FAIL ?? '0') === '0' ? 0 : 1;\n");
    const log = join(root, 'calls.log');
    writeFileSync(log, '');
    const result = spawnSync('bash', ['-c', `${stubCommands}\n${guideStep(name)}`], {
      cwd: root, encoding: 'utf8', env: { ...process.env, TMPDIR: `${root}/`, STUB_LOG: log,
        STUB_ATTACH_FAIL: '0', STUB_BAD_GUIDE: '0', STUB_DETACH_FAIL: '0', STUB_DETACH_FAIL_ONCE: '0', STUB_SCRIPT_FAIL_ON: '0', STUB_CODESIGN_FAIL: '0',
        STUB_IMAGE_BYTES: '41943057', STUB_ARCH: 'arm64', STUB_APPLICATIONS_TARGET: '/Applications', FIXTURE_APP: app,
        STUB_APPLESCRIPT: join(root, 'script.applescript'),
        STUB_LAYOUT: name === guideSteps[0] ? '330,330;180,170;480,170' : '330,330;500;180,170;480,170', ...options.env },
    });
    assert.ifError(result.error);
    return { ...result, calls: readFileSync(log, 'utf8').trim().split('\n').filter(Boolean) };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

function assertOwnMountCleanup(result) {
  const mounts = result.calls.filter((line) => line.startsWith('attach:')).map((line) => line.slice(7));
  const detached = result.calls.filter((line) => line.startsWith('detach:')).map((line) => line.slice(7));
  assert.ok(mounts.length > 0);
  assert.deepEqual(detached, mounts, 'detach must target each successfully attached mount once, without foreign mounts');
}

test('guide shell failures stop the pipeline and clean only the current owned mount, including the second image', { skip: !posix }, () => {
  for (const name of guideSteps) {
    const secondImage = name === guideSteps[1];
    const result = runGuideStep(name, { images: secondImage ? 2 : 0, env: { STUB_SCRIPT_FAIL_ON: secondImage ? '2' : '1' } });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Finder stub: close event failed \(-1708\)/);
    assertOwnMountCleanup(result);
    const failure = result.calls.findLastIndex((line) => line.startsWith('osascript:'));
    assert.deepEqual(result.calls.slice(failure + 1).map((line) => line.split(':')[0]), ['detach']);
  }
});

test('successful guide shell steps keep positioning, seal/strict verification and final readonly comparison', { skip: !posix }, () => {
  for (const name of guideSteps) {
    const result = runGuideStep(name);
    assert.equal(result.status, 0, result.stderr);
    assertOwnMountCleanup(result);
    const nested = result.calls.indexOf('nested:resources/mac-arm64/sing-box');
    const strict = result.calls.findIndex((line) => line.startsWith('codesign:--verify --deep --strict'));
    assert.ok(nested >= 0 && strict >= 0);
    if (name === guideSteps[0]) {
      const seal = result.calls.findIndex((line) => line.startsWith('codesign:--force --deep --sign'));
      assert.ok(nested < seal && seal < strict);
      assert.deepEqual(result.calls.filter((line) => /^(create|convert):/.test(line)), ['create:UDRW', 'convert:UDZO']);
      assert.equal(result.calls.at(-1), 'convert:UDZO');
    } else {
      assert.ok(strict < nested);
    }
  }
});

test('seal workspace uses logical image bytes, rounds up, and rejects empty images before attaching', { skip: !posix }, () => {
  for (const [bytes, expected] of [['8388609', '38m'], ['41943057', '102m']]) {
    const result = runGuideStep(guideSteps[0], { env: { STUB_IMAGE_BYTES: bytes } });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(result.calls.filter((line) => line.startsWith('resize:')), [`resize:${expected}`]);
    assertOwnMountCleanup(result);
  }
  for (const bytes of ['0', 'invalid']) {
    const result = runGuideStep(guideSteps[0], { env: { STUB_IMAGE_BYTES: bytes } });
    assert.notEqual(result.status, 0);
    assert.match(result.stdout + result.stderr, /Empty writable disk image/);
    assert.equal(result.calls.filter((line) => line.startsWith('attach:')).length, 0);
  }
});

test('native x64 seal needs rewrite space and preserves frozen resources with deep strict verification', {
  skip: process.platform === 'darwin' ? false : 'native clang/codesign/HFS+ regression requires macOS',
}, (t) => {
  const directory = mkdtempSync(join(tmpdir(), "polaris seal 'space' $x-"));
  const source = join(directory, 'source'), appName = 'SealFixture.app';
  const app = join(source, appName), resources = join(app, 'Contents/Resources/_up_/resources/mac-x64');
  const main = join(app, 'Contents/MacOS/inert'), image = join(directory, 'fixture.dmg');
  const mount = join(directory, 'mount'), calls = [];
  let attached = false, completed = false;
  const hash = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');
  function run(command, args, extra = {}) {
    const result = spawnSync(command, args, { encoding: 'utf8', timeout: 30_000, ...extra });
    assert.ifError(result.error);
    calls.push({ argv: [command, ...args], pid: result.pid, actualwait: result.status, signal: result.signal,
      stdout: result.stdout, stderr: result.stderr });
    return result;
  }
  function checked(command, args, extra) {
    const result = run(command, args, extra);
    assert.equal(result.status, 0, result.stderr);
    return result;
  }
  const script = guideStep(guideSteps[0]), lines = script.split('\n');
  const first = lines.findIndex((line) => line.trim().startsWith('image_bytes='));
  const last = lines.findIndex((line) => line.trim().startsWith('hdiutil resize -size'));
  assert.ok(first >= 0 && last > first, 'real workflow image-sizing commands missing');
  const sizing = lines.slice(first, last + 1).join('\n');
  const seal = lines.find((line) => line.trim().startsWith('codesign --force '));
  const verify = lines.find((line) => line.trim().startsWith('codesign --verify '));
  assert.ok(seal && verify, 'real workflow seal/verification commands missing');
  const nativeApp = join(mount, appName);
  const invoke = (body) => run('/bin/bash', ['-c', `set -euo pipefail\napps=("$NATIVE_APP")\n${body}`], {
    env: { ...process.env, NATIVE_APP: nativeApp, rw: image },
  });
  const contents = () => Object.fromEntries(['Contents/MacOS/inert',
    'Contents/Resources/_up_/resources/mac-x64/sing-box',
    'Contents/Resources/_up_/resources/mac-x64/polaris-helper'].map((name) => [name, hash(join(nativeApp, name))]));
  try {
    mkdirSync(resources, { recursive: true });
    mkdirSync(join(app, 'Contents/MacOS'));
    mkdirSync(mount);
    writeFileSync(join(source, '.metadata_never_index'), '');
    writeFileSync(join(directory, 'tiny.c'), 'int main(void) { return 0; }\n');
    writeFileSync(join(directory, 'large.c'),
      'volatile const unsigned char data[32*1024*1024]={1}; int main(int n,char**v){return data[(unsigned)n%sizeof(data)];}\n');
    for (const [input, output] of [['large.c', main], ['tiny.c', join(resources, 'sing-box')]]) {
      checked('/usr/bin/xcrun', ['clang', '-target', 'x86_64-apple-macos11.0', '-Wl,-no_adhoc_codesign',
        join(directory, input), '-o', output]);
    }
    copyFileSync(join(resources, 'sing-box'), join(resources, 'polaris-helper'));
    chmodSync(join(resources, 'polaris-helper'), 0o755);
    checked('/usr/bin/codesign', ['--sign', '-', '--timestamp=none', join(resources, 'polaris-helper')]);
    writeFileSync(join(app, 'Contents/Info.plist'), `<?xml version="1.0" encoding="UTF-8"?>
      <plist version="1.0"><dict><key>CFBundleExecutable</key><string>inert</string>
      <key>CFBundleIdentifier</key><string>test.polaris.seal-space</string>
      <key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>1</string></dict></plist>`);
    checked('/usr/bin/hdiutil', ['create', '-size', '42m', '-fs', 'HFS+', '-layout', 'NONE',
      '-srcfolder', source, '-format', 'UDRW', '-o', image, '-quiet']);
    // Counterfactual: the previous production du + 20MiB allocation really fails,
    // not a mocked codesign response. The same unsigned bytes are kept for repair.
    const oldSizing = 'need=$(( $(du -m "$rw" | cut -f1) + 20 ))\nhdiutil resize -size "${need}m" "$rw" >/dev/null';
    assert.equal(invoke(oldSizing).status, 0);
    checked('/usr/bin/hdiutil', ['attach', image, '-mountpoint', mount, '-nobrowse', '-noautoopen', '-quiet']);
    attached = true;
    const before = contents(), fs = statfsSync(mount), freeBefore = fs.bavail * fs.bsize;
    assert.ok(freeBefore < statSync(join(nativeApp, 'Contents/MacOS/inert')).size);
    const failed = invoke(seal);
    assert.notEqual(failed.status, 0, 'old allocation unexpectedly had sufficient signing workspace');
    assert.match(failed.stderr, /internal error in Code Signing subsystem/);
    assert.deepEqual(contents(), before, 'failed allocation must leave the original input bytes intact');
    checked('/usr/bin/hdiutil', ['detach', mount, '-quiet']);
    attached = false;
    const resized = invoke(sizing);
    assert.equal(resized.status, 0, resized.stderr);
    checked('/usr/bin/hdiutil', ['attach', image, '-mountpoint', mount, '-nobrowse', '-noautoopen', '-quiet']);
    attached = true;
    assert.deepEqual(contents(), before);
    const signed = invoke(seal);
    assert.equal(signed.status, 0, signed.stderr);
    const verified = invoke(verify);
    assert.equal(verified.status, 0, verified.stderr);
    const after = contents();
    for (const [name, bytes] of Object.entries(before)) {
      if (name.endsWith('/inert')) assert.notEqual(after[name], bytes, 'root executable must actually be signed');
      else assert.equal(after[name], bytes, 'frozen Core/helper must never be re-signed');
    }
    checked('/usr/bin/codesign', ['--verify', '--strict', join(nativeApp,
      'Contents/Resources/_up_/resources/mac-x64/polaris-helper')]);
    const unsigned = run('/usr/bin/codesign', ['--verify', '--strict', join(nativeApp,
      'Contents/Resources/_up_/resources/mac-x64/sing-box')]);
    assert.notEqual(unsigned.status, 0);
    assert.match(unsigned.stderr, /code object is not signed at all/);
    appendFileSync(join(nativeApp, 'Contents/Resources/_up_/resources/mac-x64/sing-box'), 'changed fixture');
    assert.notEqual(invoke(verify).status, 0, 'deep strict verification must still reject changed resources');
    t.diagnostic(JSON.stringify({ freeBefore, before, after, calls }));
    completed = true;
  } finally {
    if (attached) checked('/usr/bin/hdiutil', ['detach', mount, '-quiet']);
    if (completed) rmSync(directory, { recursive: true, force: true });
    else t.diagnostic(JSON.stringify({ retainedFailureDirectory: directory, calls }));
  }
});

test('layout, nested-code, signature and full-guide failures retain their gates and owned-mount cleanup', { skip: !posix }, () => {
  for (const name of guideSteps) {
    for (const env of [{ STUB_LAYOUT: '1,2;499' }, { STUB_NESTED_FAIL: '1' }, { STUB_CODESIGN_FAIL: '1' },
      ...(name === guideSteps[1] ? [{ STUB_LAYOUT: '330,330;499;180,170;480,170' }, { STUB_BAD_GUIDE: '1' },
        { STUB_APPLICATIONS_TARGET: '/wrong' }] : [])]) {
      const result = runGuideStep(name, { env });
      assert.notEqual(result.status, 0, JSON.stringify(env));
      assertOwnMountCleanup(result);
      if (name === guideSteps[0]) assert.equal(result.calls.filter((line) => line === 'convert:UDZO').length, 0);
    }
    const attachFailure = runGuideStep(name, { env: { STUB_ATTACH_FAIL: '1' } });
    assert.notEqual(attachFailure.status, 0);
    assert.equal(attachFailure.calls.filter((line) => line.startsWith('detach:')).length, 0);
  }
});

test('the image producer and readonly verifier reject the wrong App slice', { skip: !posix }, () => {
  for (const name of guideSteps) {
    const result = runGuideStep(name, { env: { STUB_ARCH: 'x86_64' } });
    assert.notEqual(result.status, 0);
    assert.ok(!result.calls.some((line) => /^(create|convert|codesign):/.test(line)));
  }
});

test('cleanup failure is visible and cannot turn a failed Finder operation into success', { skip: !posix }, () => {
  for (const name of guideSteps) {
    const result = runGuideStep(name, { env: { STUB_SCRIPT_FAIL_ON: '1', STUB_DETACH_FAIL: '1' } });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Finder stub: close event failed/);
    assert.match(result.stderr, /Failed to detach owned guide mount/);
    const attached = result.calls.find((line) => line.startsWith('attach:')).slice(7);
    assert.deepEqual(result.calls.filter((line) => line.startsWith('detach:')), [`detach:${attached}`, `detach:${attached}`]);
  }
});

test('normal detach failure retains diagnostics and EXIT does not repeat its force budget', { skip: !posix }, () => {
  for (const name of guideSteps) {
    const result = runGuideStep(name, { env: { STUB_DETACH_FAIL: '1' } });
    assert.equal(result.status, 22, 'preserve the primary native failure through EXIT');
    assert.match(result.stderr, /hdiutil stub: detach failed \(22\)/);
    assert.match(result.stderr, /normal detach exited 22/);
    assert.match(result.stderr, /forced detach exited 22/);
    assert.match(result.stderr, /EXIT will not replay/);
    const attached = result.calls.find((line) => line.startsWith('attach:')).slice(7);
    assert.deepEqual(result.calls.filter((line) => line.startsWith('detach:')), [`detach:${attached}`, `detach:${attached}`]);
    if (name === guideSteps[0]) assert.equal(result.calls.filter((line) => line === 'convert:UDZO').length, 0);
  }
});

test('one graceful failure can use the existing owned force fallback once', { skip: !posix }, () => {
  for (const name of guideSteps) {
    const result = runGuideStep(name, { env: { STUB_DETACH_FAIL_ONCE: '1' } });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stderr, /normal detach exited 22/);
    assert.doesNotMatch(result.stderr, /forced detach exited|EXIT will not replay/);
    const attached = result.calls.find((line) => line.startsWith('attach:')).slice(7);
    assert.deepEqual(result.calls.filter((line) => line.startsWith('detach:')), [`detach:${attached}`, `detach:${attached}`]);
  }
});
