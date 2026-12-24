import assert from 'node:assert/strict';
import test, { mock } from 'node:test';
import {
  appendFileSync, chmodSync, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync,
  rmSync, symlinkSync, writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { format } from 'node:util';
import { fileURLToPath } from 'node:url';
import { digest } from './desktop-core/source-graph.mjs';
import { selectedCoreManifest } from './lib/core-identity.mjs';
import { main } from './macos-nested-code.mjs';
import { buildMacosApp, verifyMacosAppLayout } from './build-macos-app.mjs';

// `macos-nested-code.mjs` 只在 macOS 打包腿上真跑（那里才有 codesign）。这里测的是它的**控制流**：
// 只读校验的分流、日志和失败传播。`file` 与 `codesign` 由注入的 `run` 模拟：
//   · `file`：内容以 `MACHO-` 开头 ⇒ 报 Mach-O，否则报文本；
//   · `codesign --verify`：内容含 SIGNED ⇒ 0；含 BROKEN ⇒ 1 并报「签名无效」；否则 1 并报
//     「code object is not signed at all」（真 codesign 对未签名文件的原话）；
//   · `codesign` 把每次调用的全部参数记进日志，一行一次；
//   · 发布核验由注入的结果代替；`real: true` 时用真的发布核验入口，用于核对它拒绝坏清单。
// `release-consumer.test.mjs` 覆盖正式核验入口的签名判据；本文件的模拟不给出真实验签证据。
// 真 codesign 的行为（linker-signed 签名是否过 `--strict`、`--deep` 是否触碰 Resources）不在本文件射程内。
const SCRIPT = join(dirname(fileURLToPath(import.meta.url)), 'macos-nested-code.mjs');
const repository = fileURLToPath(new URL('../', import.meta.url));
const config = JSON.parse(readFileSync(join(repository, 'app/product.json'), 'utf8'));
const productIdentifier = readFileSync(join(repository, 'packaging/desktop-product-identifier.txt'), 'utf8').trim();
const implicitInfo = 'app/Info.plist', override = 'packaging/macos-metadata/Info.macos.plist';
const locales = ['en', 'zh-Hans', 'zh-Hant', 'ru', 'fa'];
const location = readFileSync(join(repository, override), 'utf8').match(/<key>NSLocationUsageDescription<\/key>\s*<string>([^<]+)/)[1];
const localizedFiles = Object.fromEntries(locales.map(locale => {
  const name = `${locale}.lproj/InfoPlist.strings`;
  return [name, join('packaging/macos-localizations', name)];
}));
const artwork = { 'icon.icns': 'packaging/macos-metadata/icon.icns', ...localizedFiles };
// Native carriers keep their identity, version and locales without an empty ATS exception.
const nativeInfo = {
  CFBundleDevelopmentRegion: 'English', CFBundleDisplayName: 'Polaris', CFBundleExecutable: 'polaris',
  CFBundleIdentifier: productIdentifier, CFBundleInfoDictionaryVersion: '6.0', CFBundleName: 'Polaris',
  CFBundlePackageType: 'APPL', CFBundleShortVersionString: config.version, CFBundleVersion: config.version,
  CSResourcesFileMapped: true, LSApplicationCategoryType: 'public.app-category.utilities', LSMinimumSystemVersion: '13.0',
  CFBundleIconFile: 'icon.icns', LSRequiresCarbon: true, NSHighResolutionCapable: true,
  NSHumanReadableCopyright: config.bundle.copyright,
  CFBundleLocalizations: locales, NSLocationUsageDescription: location,
};

function stubRun(log, missing) {
  return (command, args, options) => {
    const last = args.at(-1);
    if (command === missing) return { status: null, error: Object.assign(new Error(`spawnSync ${command} ENOENT`), { code: 'ENOENT' }) };
    if (command === '/usr/bin/plutil') {
      if (args[1] === 'xml1') {
        assert.deepEqual(args.slice(0, 3), ['-convert', 'xml1', '-o']);
        assert.equal(last, '-');
        writeFileSync(args[3], options.input);
        return { status: 0, stdout: '', stderr: '' };
      }
      assert.deepEqual(args.slice(0, -1), ['-convert', 'json', '-o', '-', '--']);
      let content = readFileSync(last, 'utf8');
      if (last.endsWith(implicitInfo)) {
        content = JSON.stringify({ CFBundleLocalizations: [...content.matchAll(/<string>([^<]+)<\/string>/g)].map(match => match[1]) });
      } else if (last.endsWith(override)) {
        content = JSON.stringify({ NSLocationUsageDescription: content.match(/<key>NSLocationUsageDescription<\/key>\s*<string>([^<]+)/)[1] });
      }
      return { status: 0, stdout: content, stderr: '' };
    }
    if (command === 'file') {
      return { status: 0, stdout: readFileSync(last, 'utf8').startsWith('MACHO-') ? 'Mach-O 64-bit executable\n' : 'ASCII text\n', stderr: '' };
    }
    assert.equal(command, 'codesign');
    appendFileSync(log, `${args.join(' ')}\n`);
    if (args[0] !== '--verify') return { status: 64, stdout: '', stderr: '' };
    const body = readFileSync(last, 'utf8');
    if (body.includes('SIGNED')) return { status: 0, stdout: '', stderr: '' };
    if (body.includes('BROKEN')) return { status: 1, stdout: '', stderr: `${last}: invalid signature (code or signature have been modified)\n` };
    return { status: 1, stdout: '', stderr: `${last}: code object is not signed at all\n` };
  };
}

const ARM_SIGNED = 'MACHO-arm64 SIGNED';
const ARM_BARE = 'MACHO-arm64 bare';
const ARM_BROKEN = 'MACHO-arm64 BROKEN';
const X64_SIGNED = 'MACHO-x86_64 SIGNED';
const X64_BARE = 'MACHO-x86_64 bare';
const X64_BROKEN = 'MACHO-x86_64 BROKEN';
const FAT_BARE = 'MACHO-fat bare';

/**
 * 夹具根目录名带空格、单引号、`$` 与非 ASCII：脚本里任何一处漏引号都会在这里断。
 * `ref` 缺省与包内内核同内容（= 打包没有改写内核）。
 */
function fixture(files, { ref } = {}) {
  const root = mkdtempSync(join(tmpdir(), "polaris nested 'code' $x 核-"));
  mkdirSync(join(root, 'app'));
  writeFileSync(join(root, 'app/core-manifest.json'), '{}');
  const app = join(root, 'Polaris.app');
  const refBytes = ref ?? files['sing-box'] ?? ARM_SIGNED;
  const key = refBytes.startsWith('MACHO-x86_64') ? 'mac-x64' : 'mac-arm64';
  const core = join(app, 'Contents', 'Resources', '_up_', 'resources', key);
  mkdirSync(core, { recursive: true });
  writeFileSync(join(app, 'Contents', 'Info.plist'), JSON.stringify(nativeInfo));
  const launcher = join(app, 'Contents/MacOS/polaris');
  mkdirSync(dirname(launcher));
  writeFileSync(launcher, 'inert App', { mode: 0o755 });
  for (const [name, source] of Object.entries(artwork)) {
    const target = join(app, 'Contents/Resources', name);
    mkdirSync(dirname(target), { recursive: true });
    copyFileSync(join(repository, source), target);
    if (Object.hasOwn(localizedFiles, name)) chmodSync(target, 0o644);
  }
  for (const [name, body] of Object.entries(files)) {
    writeFileSync(join(core, name), body, { mode: body.startsWith('MACHO-') ? 0o755 : 0o644 });
  }
  const refPath = join(root, 'resources', key, 'sing-box');
  mkdirSync(dirname(refPath), { recursive: true });
  writeFileSync(refPath, refBytes, { mode: 0o755 });
  const helper = files['polaris-helper'] ?? ARM_SIGNED;
  writeFileSync(join(dirname(refPath), 'polaris-helper'), helper, { mode: 0o755 });
  const contract = { version: '1.0.0-fixture', platforms: { [key]: {
    providerFingerprint: 'a'.repeat(64), core: { member: 'sing-box', bytes: Buffer.byteLength(refBytes), sha256: digest(refBytes) }, sidecar: null,
  } } };
  const installation = JSON.stringify(selectedCoreManifest(contract, key, '1.0.0-fixture', digest(helper)));
  for (const directory of [dirname(refPath), core]) writeFileSync(join(directory, 'core-manifest.json'), installation);
  const log = join(root, 'codesign.log');
  writeFileSync(log, '');
  return { root, app, core, ref: refPath, log, files };
}

const snapshot = (dir) => Object.fromEntries(readdirSync(dir).sort().map((name) => [name, readFileSync(join(dir, name), 'utf8')]));
const signCalls = (fx) => readFileSync(fx.log, 'utf8').split('\n').filter((line) => /--sign|--force|--remove-signature/.test(line));

/**
 * 每次运行都附带两条不随用例变化的不变量：
 *   · 包内内核与源内核的字节都没变；
 *   · 没有任何一次签名类调用的参数里出现内核路径。
 */
function run(fx, { state = 'signed', real = false, missing, host = 'darwin' } = {}) {
  const coreBefore = existsSync(join(fx.core, 'sing-box')) ? readFileSync(join(fx.core, 'sing-box'), 'utf8') : null;
  const refBefore = readFileSync(fx.ref, 'utf8');
  const stdout = [], stderr = [];
  const log = mock.method(console, 'log', (...args) => stdout.push(format(...args)));
  const error = mock.method(console, 'error', (...args) => stderr.push(format(...args)));
  let status;
  try {
    status = main([fx.app, fx.ref], stubRun(fx.log, missing),
      real ? undefined : () => ({ macCodeSignature: { state } }), host);
  } finally {
    log.mock.restore();
    error.mock.restore();
  }
  const result = { status, stdout: stdout.join('\n'), stderr: stderr.join('\n') };
  if (coreBefore !== null) {
    assert.equal(readFileSync(join(fx.core, 'sing-box'), 'utf8'), coreBefore, '包内内核字节被改写');
  }
  assert.equal(readFileSync(fx.ref, 'utf8'), refBefore, '源内核字节被改写');
  const touched = signCalls(fx).filter((line) => line.includes('sing-box') || line.includes('source-core'));
  assert.deepEqual(touched, [], '签名命令碰了内核');
  return result;
}

function withFixture(files, options, body) {
  const fx = fixture(files, options);
  try {
    return body(fx);
  } finally {
    rmSync(fx.root, { recursive: true, force: true });
  }
}

test('standalone macOS App layout matches native product metadata and preserves platform resources', () => {
  const root = mkdtempSync(join(tmpdir(), "polaris native 'app' $x-"));
  const stage = (member, content, mode) => {
    const destination = join(root, member);
    mkdirSync(dirname(destination), { recursive: true });
    if (content === undefined) copyFileSync(join(repository, member), destination);
    else writeFileSync(destination, content);
    if (mode !== undefined) chmodSync(destination, mode);
  };
  try {
    for (const path of ['Cargo.toml', 'app/Cargo.toml', 'app/product.json', 'app/core-manifest.json',
      'packaging/desktop-product-identifier.txt', implicitInfo, override, 'LICENSE', 'NOTICE', 'THIRD-PARTY-LICENSES.md',
      ...Object.values(artwork)]) stage(path);
    stage('resources/dashboard/index.html', 'inert dashboard');
    stage('resources/data/fixture.srs', 'inert data');
    const runPlist = process.platform === 'darwin' ? spawnSync : stubRun(join(root, 'unused-codesign-log'));
    for (const platform of ['mac-arm64', 'mac-x64']) {
      for (const member of ['sing-box', 'polaris-helper']) {
        stage(`resources/${platform}/${member}`, `${platform} ${member}`, 0o755);
      }
      for (const member of ['core-manifest.json', 'core-release/licenses/NOTICE']) {
        stage(`resources/${platform}/${member}`, `${platform} ${member}`);
      }
      const input = join(root, platform + '-app');
      const output = join(root, platform + '-bundle');
      stage(platform + '-app', platform + ' first product bytes', 0o755);
      const app = buildMacosApp(input, output, platform, { root, run: runPlist, env: {} });
      const contents = join(app, 'Contents'), resources = join(contents, 'Resources');
      const executable = join(contents, 'MacOS/polaris');
      assert.equal(app, join(output, 'Polaris.app'));
      const plist = runPlist('/usr/bin/plutil', ['-convert', 'json', '-o', '-', '--', join(contents, 'Info.plist')], { encoding: 'utf8' });
      assert.equal(plist.status, 0, plist.stderr);
      assert.deepEqual(JSON.parse(plist.stdout), nativeInfo);
      assert.deepEqual(readFileSync(executable), readFileSync(input));
      assert.ok(lstatSync(executable).mode & 0o111);
      for (const member of ['core-manifest.json', '_up_/LICENSE', '_up_/NOTICE', '_up_/THIRD-PARTY-LICENSES.md',
        '_up_/resources/dashboard/index.html', '_up_/resources/data/fixture.srs', ...Object.keys(artwork)]) {
        assert.ok(lstatSync(join(resources, member)).isFile(), member);
      }
      const installed = join(resources, '_up_', 'resources');
      assert.deepEqual(readdirSync(installed).sort(), ['dashboard', 'data', platform].sort());
      for (const member of ['sing-box', 'polaris-helper', 'core-manifest.json', 'core-release/licenses/NOTICE']) {
        assert.equal(readFileSync(join(installed, platform, member), 'utf8'), `${platform} ${member}`);
      }
      for (const member of ['sing-box', 'polaris-helper']) {
        assert.equal(lstatSync(join(installed, platform, member)).mode & 0o777, 0o755);
      }
      assert.doesNotThrow(() => verifyMacosAppLayout(app, runPlist, root));
      const icon = join(resources, 'icon.icns');
      appendFileSync(icon, 'changed resource');
      assert.throws(() => verifyMacosAppLayout(app, runPlist, root), /bundle resource differs: Resources\/icon.icns/);
      copyFileSync(join(root, artwork['icon.icns']), icon);
      chmodSync(executable, 0o644);
      assert.throws(() => verifyMacosAppLayout(app, runPlist, root), /lacks execute permission/);
      assert.throws(() => buildMacosApp(input, output, platform, { root, run: runPlist, env: {} }), { code: 'EEXIST' });
    }

    const signingHash = 'a'.repeat(40);
    const signingName = 'fixture identity';
    const p12 = Buffer.from('fixture p12');
    const signingInputs = {
      APPLE_SIGNING_IDENTITY: signingName,
      APPLE_CERTIFICATE: p12.toString('base64'),
      APPLE_CERTIFICATE_PASSWORD: 'fixture passphrase',
    };
    for (const mode of ['identity', 'certificate', 'certificate-only', 'identity-mismatch', 'import-error', 'sign-error']) {
      const imported = mode !== 'identity';
      const env = imported ? { ...signingInputs } : { APPLE_SIGNING_IDENTITY: signingName };
      if (mode === 'certificate-only') delete env.APPLE_SIGNING_IDENTITY;
      if (mode === 'identity-mismatch') env.APPLE_SIGNING_IDENTITY = 'different fixture';
      const output = join(root, mode + '-bundle');
      const bundle = join(output, 'Polaris.app');
      const calls = [];
      let keychain;
      const run = (tool, args, options) => {
        if (tool === '/usr/bin/plutil') return runPlist(tool, args, options);
        assert.deepEqual(options.env, {});
        calls.push(args[0]);
        if (tool === '/usr/bin/security') {
          if (args[0] === 'create-keychain') keychain = args.at(-1);
          assert.equal(args[0] === 'import' ? args[args.indexOf('-k') + 1] : args.at(-1), keychain);
          if (args[0] === 'import') {
            assert.deepEqual(readFileSync(args[1]), p12);
            assert.equal(lstatSync(args[1]).mode & 0o777, 0o600);
            assert.equal(args[args.indexOf('-P') + 1], signingInputs.APPLE_CERTIFICATE_PASSWORD);
            if (mode === 'import-error') return { status: 1, stderr: 'do not echo this output' };
          }
          if (args[0] === 'find-identity') {
            assert.ok(!existsSync(join(dirname(keychain), 'signing.p12')));
            return { status: 0, stdout: `  1) ${signingHash} "${signingName}"\n` };
          }
        } else {
          assert.equal(tool, '/usr/bin/codesign');
          assert.equal(args.at(-1), bundle);
          if (args[0] === '--force') {
            assert.deepEqual(args, ['--force', '--sign', imported ? signingHash : signingName,
              ...(imported ? ['--keychain', keychain] : []), '--options', 'runtime', bundle]);
            if (mode === 'sign-error') return { status: 1, stderr: 'do not echo this output' };
          } else {
            assert.deepEqual(args, ['--verify', '--deep', '--strict', '-R', '=anchor apple generic', bundle]);
          }
        }
        return { status: 0 };
      };
      const stageSigned = () => buildMacosApp(join(root, 'mac-arm64-app'), output, 'mac-arm64', { root, run, env });
      switch (mode) {
        case 'identity':
          assert.equal(stageSigned(), bundle);
          assert.deepEqual(calls, ['--force', '--verify']);
          break;
        case 'certificate':
        case 'certificate-only':
          assert.equal(stageSigned(), bundle);
          assert.deepEqual(calls, ['create-keychain', 'unlock-keychain', 'import', 'set-key-partition-list',
            'find-identity', '--force', '--verify', 'delete-keychain']);
          break;
        case 'identity-mismatch':
          assert.throws(stageSigned, /one matching macOS signing identity/);
          assert.ok(!calls.includes('--force'));
          assert.equal(calls.at(-1), 'delete-keychain');
          assert.ok(!existsSync(output));
          break;
        default:
          assert.throws(stageSigned, mode === 'import-error' ? /^Error: Could not import/ : /^Error: Could not sign/);
          assert.equal(calls.at(-1), 'delete-keychain');
          assert.ok(!existsSync(output));
      }
      if (imported) assert.ok(!existsSync(dirname(keychain)));
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('actual macOS seal reader binds the installed CFBundleIdentifier to the native desktop profile owner', () => {
  assert.equal(productIdentifier, config.identifier);
  const profile = readFileSync(new URL('../app/src/desktop_profile_transfer.rs', import.meta.url), 'utf8');
  assert.match(profile, /const NEW_ID: &str = include_str!\("\.\.\/\.\.\/packaging\/desktop-product-identifier\.txt"\)\.trim_ascii\(\)/u);
  for (const architecture of [ARM_SIGNED, X64_SIGNED]) {
    withFixture({ 'sing-box': architecture, 'polaris-helper': architecture }, {}, (fx) => {
      const expected = run(fx);
      assert.equal(expected.status, 0, expected.stderr);
      const plist = join(fx.app, 'Contents', 'Info.plist');
      for (const value of ['com.polaris.app', productIdentifier + '.debug', undefined, ' ' + productIdentifier]) {
        writeFileSync(plist, JSON.stringify({ ...nativeInfo, CFBundleIdentifier: value }));
        const wrong = run(fx);
        assert.equal(wrong.status, 1, wrong.stderr);
        assert.match(wrong.stderr, /CFBundleIdentifier/);
      }
      writeFileSync(plist, 'unreadable plist data');
      const invalid = run(fx);
      assert.equal(invalid.status, 1, invalid.stderr);
      assert.match(invalid.stderr, /Could not parse macOS plist: Info.plist/);
      rmSync(plist);
      const outside = join(fx.root, 'other.plist');
      writeFileSync(outside, JSON.stringify({ CFBundleIdentifier: productIdentifier }));
      if (process.platform !== 'win32') symlinkSync(outside, plist);
      const alias = run(fx);
      assert.equal(alias.status, 1, alias.stderr);
      assert.match(alias.stderr, /Contents\/Info\.plist/);
    });
  }
});

test('actual nested-code entry rejects malformed explicit release selection', () => {
  withFixture({ 'sing-box': ARM_SIGNED, 'polaris-helper': ARM_SIGNED }, {}, (fx) => {
    const real = { real: true };
    writeFileSync(join(fx.root, 'app/core-manifest.json'), JSON.stringify({ desktopRelease: null }));
    const rejected = run(fx, real);
    assert.notEqual(rejected.status, 0); assert.match(rejected.stderr, /[Ee]xplicit|selection|contract/);
    assert.match(rejected.stderr, /包内内核未通过发布核验/);
    assert.deepEqual(signCalls(fx), []);
    rmSync(join(fx.root, 'app/core-manifest.json'));
    const missing = run(fx, real);
    assert.notEqual(missing.status, 0); assert.match(missing.stderr, /core-manifest\.json/);
    assert.deepEqual(signCalls(fx), []);
  });
});

test('所有架构 helper 未签或损坏均拒绝且不补签', () => {
  for (const helper of [X64_BARE, ARM_BARE, FAT_BARE, X64_BROKEN, ARM_BROKEN]) {
    withFixture({ 'sing-box': ARM_SIGNED, 'polaris-helper': helper }, {}, (fx) => {
      const before = snapshot(fx.core), result = run(fx);
      assert.equal(result.status, 1, result.stdout);
      assert.match(result.stderr, /helper.*签名必须在 App 编译前完成/);
      assert.deepEqual(snapshot(fx.core), before);
      assert.deepEqual(signCalls(fx), []);
    });
  }
});

test('发布核验返回未签名状态时记录 Intel notice 和计数，缺少状态时拒绝', () => {
  withFixture({ 'sing-box': X64_BARE, 'polaris-helper': X64_SIGNED }, {}, (fx) => {
    const result = run(fx, { state: 'unsigned' });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /::notice::.*没有签名的 x86_64 内核，按原字节放行/);
    assert.match(result.stdout, /未签名的 x86_64 1 份/);
    assert.deepEqual(signCalls(fx), []);

    const missing = run(fx, { state: '' });
    assert.equal(missing.status, 1);
    assert.match(missing.stderr, /包内内核缺少已核验的签名状态/);
    assert.doesNotMatch(missing.stdout, /::notice::/);

    // 只有 macOS 上发布核验才观察实际签名；别处给出的签名状态不算数。
    const elsewhere = run(fx, { host: 'linux' });
    assert.equal(elsewhere.status, 1);
    assert.match(elsewhere.stderr, /包内内核未通过发布核验/);
  });
});

test('包内内核与源内核字节不同必须失败（签名有效也不行）', () => {
  withFixture({ 'sing-box': `${ARM_SIGNED} resigned`, 'polaris-helper': ARM_SIGNED }, { ref: ARM_SIGNED }, (fx) => {
    const result = run(fx);
    assert.equal(result.status, 1, result.stdout);
    assert.match(result.stderr, /包内内核与源内核字节不同/);
    assert.deepEqual(signCalls(fx), []);
  });
});

test('全部核验通过时保留原字节，helper 仍在本地逐个验签', () => {
  withFixture({ 'sing-box': ARM_SIGNED, 'polaris-helper': ARM_SIGNED, 'notes.txt': 'plain' }, {}, (fx) => {
    const before = snapshot(fx.core);
    const result = run(fx);
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(snapshot(fx.core), before);
    assert.deepEqual(signCalls(fx), []);
    assert.doesNotMatch(result.stdout, /::warning::|::notice::/);
    const calls = readFileSync(fx.log, 'utf8');
    assert.match(calls, /--verify --strict .*polaris-helper/);
    assert.doesNotMatch(calls, /sing-box/);
  });
});

test('both macOS architectures reject a Core or Helper that lost execute permission', () => {
  for (const binary of [ARM_SIGNED, X64_SIGNED]) {
    withFixture({ 'sing-box': binary, 'polaris-helper': binary }, {}, (fx) => {
      assert.equal(run(fx).status, 0);
      for (const member of ['sing-box', 'polaris-helper']) {
        const path = join(fx.core, member);
        // Core release verification compares the source and packaged file modes.
        if (member === 'sing-box') chmodSync(fx.ref, 0o644);
        chmodSync(path, 0o644);
        const result = run(fx);
        assert.equal(result.status, 1, `${binary} ${member} must be executable`);
        assert.match(result.stderr, new RegExp(`包内文件缺少执行权限：[^\\n]+/${member}$`));
        assert.equal(lstatSync(path).mode & 0o777, 0o644);
        chmodSync(path, 0o755);
        if (member === 'sing-box') chmodSync(fx.ref, 0o755);
      }
      assert.equal(run(fx).status, 0);
    });
  }
});

test('未登记的 Mach-O 验不过即失败，不替它补签', () => {
  withFixture({ 'sing-box': ARM_SIGNED, 'polaris-helper': ARM_SIGNED, 'stray-tool': ARM_BARE }, {}, (fx) => {
    const result = run(fx);
    assert.equal(result.status, 1, result.stdout);
    assert.match(result.stderr, /未登记的 Mach-O 没有有效签名：.*stray-tool/);
    assert.equal(readFileSync(join(fx.core, 'stray-tool'), 'utf8'), ARM_BARE);
    assert.deepEqual(signCalls(fx), []);
  });
});

test('两个必需 Mach-O 少一个必须失败', () => {
  for (const [files, need] of [
    [{ 'polaris-helper': ARM_SIGNED }, 'sing-box'],
    [{ 'sing-box': 'SIGNED but plain text', 'polaris-helper': ARM_SIGNED }, 'sing-box'],
    [{ 'sing-box': ARM_SIGNED }, 'polaris-helper'],
  ]) {
    withFixture(files, {}, (fx) => {
      const result = run(fx);
      assert.equal(result.status, 1, `缺 ${need} 应失败`);
      assert.match(result.stderr, new RegExp(`没有扫到 Mach-O「${need}」`));
    });
  }
});

test('符号链接不被跟随：指向包外的 sing-box 链接不算包内内核，包外文件不被触碰', () => {
  withFixture({ 'polaris-helper': ARM_SIGNED }, { ref: ARM_SIGNED }, (fx) => {
    const outside = join(fx.root, 'outside-core');
    writeFileSync(outside, ARM_BARE);
    symlinkSync(outside, join(fx.core, 'sing-box'));
    const result = run(fx);
    assert.equal(result.status, 1, result.stdout);
    assert.match(result.stderr, /没有扫到 Mach-O「sing-box」/);
    assert.equal(readFileSync(outside, 'utf8'), ARM_BARE);
    assert.doesNotMatch(readFileSync(fx.log, 'utf8'), /outside-core/);
  });
});

test('参数不对、缺源内核、缺工具时拒绝执行（rc=2），而不是静默通过', () => {
  withFixture({ 'sing-box': ARM_SIGNED, 'polaris-helper': ARM_SIGNED }, {}, (fx) => {
    const call = (args) => spawnSync(process.execPath, [SCRIPT, ...args], { encoding: 'utf8' });
    assert.equal(call(['check', fx.app, fx.ref]).status, 2);
    assert.equal(call([join(fx.root, 'nope.app'), fx.ref]).status, 2);
    const noRef = call([fx.app]);
    assert.equal(noRef.status, 2);
    assert.match(noRef.stderr, /用法 macos-nested-code.mjs <App.app> <源内核文件>/);
    const missingRef = call([fx.app, join(fx.root, 'missing-core')]);
    assert.equal(missingRef.status, 2);
    assert.match(missingRef.stderr, /第二个参数必须是源内核文件/);
    // 正向对照：同一套参数在工具齐全时是通过的，下面那次 rc=2 才能归因到「缺 codesign」。
    assert.equal(run(fx).status, 0);

    const noTool = run(fx, { missing: 'codesign' });
    assert.equal(noTool.status, 2, noTool.stderr);
    assert.match(noTool.stderr, /找不到命令 codesign/);
  });
});
